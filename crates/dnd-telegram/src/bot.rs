//! Telegram adapter for Ironscribe v2: commands, reply-to-scene & DM actions,
//! short-token inline callbacks, fast lock + async turn resolution, hardened outbox,
//! deadline sweeper + reminders, group migration, and graceful long-polling runner.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cleanup::{
    CleanupTracker, EPHEMERAL_ERROR_SECS, clear_inline_buttons, format_cleanup_duration,
    parse_cleanup_arg, set_disabled_result_button,
};
use crate::releases::{CURRENT_VERSION, announce_current_release, format_recent_changelog};
use crate::target::{
    ChatTarget, is_chat_gone, is_real_reply_to_bot, is_topic_closed, is_topic_deleted,
    send_document_plain, send_photo_html, send_plain, send_text_html, send_text_html_reply,
    strip_html_tags,
};
use crate::{
    CB_NOOP_DISABLED, CB_PREFIX_ABILITY, CB_PREFIX_AID, CB_PREFIX_DETAILS, CB_PREFIX_DETAILS_PAGE,
    CB_PREFIX_FORMAT, CB_PREFIX_INSPIRATION, CB_PREFIX_JOIN, CB_PREFIX_PAY, CB_PREFIX_PERK,
    CB_PREFIX_REST, CB_PREFIX_RESTART_CANCEL, CB_PREFIX_RESTART_OK, CB_PREFIX_REVIVE,
    CB_PREFIX_ROLL, CB_PREFIX_SAFE, CB_PREFIX_SECRET, CB_PREFIX_SHARE_HERO, CB_PREFIX_VOTE, TgBot,
    observe_tg,
};

use dnd_domain::CampaignId;
use dnd_domain::event::GameEvent;
use dnd_domain::memory::{EntryKind, EpisodeSummary, EpistemicStatus};
use dnd_domain::model::{
    Ability, Campaign, CampaignRole, CharacterSheet, Condition, ItemStatus, UserId,
};
use dnd_domain::scenario::{ScenarioGraph, SceneId};
use dnd_domain::window::{
    ActionWindow, PlayerSlotState, StakesProposal, WindowId, WindowKind, WindowPreset, WindowStatus,
};
use dnd_engine::coordinator::{
    EngineError, OneshotMode, SubmitOutcome, TurnCoordinator, WindowResolution,
};
use dnd_map::GridMap;
use dnd_rules::pregens::PregenArchetype;
use dnd_storage::{PendingDelivery, Storage, UiCallback};
use dnd_telemetry::{
    ChatTypeLabel, CommandLabel, MembershipEventLabel, Metrics, OutcomeLabel, UpdateKind,
    WindowCloseLabel, log_biz_event, redact_chat_id_for_log,
};
use serde_json::{Value, json};
use teloxide::dispatching::Dispatcher;
use teloxide::prelude::*;
use teloxide::types::{
    BotCommand, BotCommandScope, ChatAction, ChatId, ChatMemberUpdated, InlineKeyboardButton,
    InlineKeyboardMarkup, MessageId, ParseMode, ReactionType,
};
use teloxide::utils::command::BotCommands;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;
use uuid::Uuid;

const CALLBACK_TTL_MS: u64 = 12 * 60 * 60 * 1000;
const CALLBACK_GRACE_MS: u64 = 15 * 60 * 1000;
const ONESHOT_CONFIRM_TTL_MS: u64 = 5 * 60 * 1000;
const CANCEL_ONESHOT_PREFIX: &str = "cancel-oneshot:";
const SWEEP_INTERVAL_MS: u64 = 30_000;
const REMINDER_HORIZON_MS: u64 = 60 * 60 * 1000;
const OUTBOX_TOMBSTONE_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const TELEGRAM_MAX_UTF16: usize = 3_900;
const MAX_ACTION_CHARS: usize = 1_500;
const MAX_STATUS_PREVIEW_CHARS: usize = 80;
const MAX_DELIVERY_ATTEMPTS: u32 = 10;
const DELIVERY_RETRY_BASE_MS: u64 = 30_000;
const DELIVERY_CLAIM_LEASE_MS: u64 = 60_000;
const ANONYMOUS_ADMIN_BOT_ID: u64 = 1_087_968_824;

fn delivery_retry_delay_ms(attempts: u32) -> u64 {
    DELIVERY_RETRY_BASE_MS.saturating_mul(1_u64 << attempts.min(5))
}

const WELCOME_GROUP: &str = concat!(
    "<b>Привет! Я Ironscribe, ведущий для вашей игры в D&amp;D прямо в Telegram.</b>\n\n",
    "Я не читаю обычную переписку в чате и не влезаю в обсуждения. ",
    "Отвечаю только на команды и на реплаи прямо к моим сообщениям.\n\n",
    "<b>Как начать:</b>\n",
    "1. Запустите короткое приключение командой /new_oneshot.\n",
    "2. Выберите героя кнопкой под сценой или командой /join.\n",
    "3. Чтобы походить, ответьте реплаем на сообщение мастера.\n\n",
    "Полные правила игры и список всех команд: /rules",
);

const WELCOME_PRIVATE: &str = concat!(
    "<b>Привет! Я Ironscribe, ИИ-ведущий для игры в D&amp;D прямо в Telegram.</b>\n\n",
    "Здесь, в личных сообщениях, можно играть в одиночку: просто пишите, что делает ваш герой, ",
    "отвечать реплаем не обязательно.\n\n",
    "<b>Как начать:</b>\n",
    "1. Запустите короткое приключение командой /new_oneshot (или /new_oneshot с вашей темой).\n",
    "2. Выберите класс героя кнопкой под сценой или командой /join.\n",
    "3. Напишите действие героя, подтвердите ставки и бросьте кубик кнопкой.\n\n",
    "Чтобы играть с друзьями, добавьте меня в групповой чат. Полные правила: /rules",
);

const GROUP_JOIN_WELCOME: &str = concat!(
    "<b>Привет! Я Ironscribe, ведущий для вашей партии в D&amp;D прямо в этом чате.</b>\n\n",
    "Я не читаю вашу обычную переписку и не мешаю обсуждать планы (включен режим приватности). ",
    "Включаюсь только по командам и когда вы отвечаете реплаем прямо на мое сообщение.\n\n",
    "<b>Права администратора не нужны:</b> бот сам умеет убирать свои служебные сообщения (/cleanup). ",
    "В группах с топиками просто запустите /new_oneshot в нужном топике (или перенесите игру командой /topic).\n\n",
    "<b>С чего начать:</b>\n",
    "1. Введите /new_oneshot, чтобы запустить приключение.\n",
    "2. Каждый участник выбирает героя кнопкой под сценой (или командой /join).\n",
    "3. Чтобы заявить действие, ответьте реплаем на сцену и напишите, что делает ваш герой.\n\n",
    "Подробные правила и все команды всегда доступны по кнопке ниже или через /rules.",
);

const RULES_GUIDE: &str = concat!(
    "<b>Как играть с Ironscribe</b>\n\n",
    "<b>1. Как проходит ход</b>\n",
    "Мастер описывает сцену и спрашивает: «Что делаете?». ",
    "В группе обсуждайте план как обычно, бот не мешает; когда решили, ответьте <b>реплаем на сообщение мастера</b>. ",
    "В личных сообщениях можно просто написать действие без реплая.\n\n",
    "<b>2. Ставки, характеристики и честные кубики</b>\n",
    "Сначала бот покажет, как понял ваше действие, формулу броска, сложность (DC) и чем грозит неудача. ",
    "Характеристики героя (СИЛ, ЛОВ, ТЕЛ, ИНТ, МДР, ХАР), владения, предметы и состояния автоматически учитываются в броске; ",
    "HP показывает здоровье героя (при 0 HP герой теряет сознание, пока союзники не помогут), AC показывает защиту от атак. ",
    "Нажмите <b>«🎲 Рискнуть»</b> для броска (или <b>«🛡 Безопасно»</b>, чтобы пройти без броска, если предложен безопасный вариант). ",
    "Кубик бросает сам бот, без подкруток. Если передумали до броска, просто отредактируйте свое сообщение.\n\n",
    "<b>3. Если кто-то занят</b>\n",
    "У каждого хода есть срок (обычно 12 часов). Если все активные игроки сходили, ход закрывается раньше. ",
    "Если кто-то не успел, история идет дальше, а герой не получает штрафов и не погибает. ",
    "Можно написать /pause, чтобы спокойно отойти, а потом /resume (бот кратко расскажет, что произошло без вас).\n\n",
    "<b>4. Общие решения</b>\n",
    "Когда группе нужно выбрать один путь, бот запускает голосование кнопками. ",
    "Те, кто сейчас молчит, не тормозят выбор.\n\n",
    "<b>Команды в чате:</b>\n",
    "/new_oneshot (начать новое приключение или /new_oneshot старт для готового приключения без генерации)\n",
    "/join (выбрать класс героя или /join маг)\n",
    "/hero (карточка вашего героя: HP, AC, характеристики, снаряжение)\n",
    "/rest (устроить короткий или долгий привал отряда)\n",
    "/rename (переименовать вашего героя)\n",
    "/rules (показать эти правила)\n",
    "/status (кто уже сходил и сколько времени осталось)\n",
    "/summary (короткая сводка прошлых событий и улик)\n",
    "/map (показать карту текущей сцены)\n",
    "/pause и /resume (поставить героя на паузу и вернуться)\n",
    "/extend (продлить срок хода еще на 6 часов)\n",
    "/export (скачать историю партии файлом)\n",
    "/cleanup (настроить автоуборку служебных сообщений бота)\n",
    "/topic (привязать игру к текущему топику форума)\n",
    "/changelog (последние обновления бота)",
);

const INFO_RULES_CALLBACK: &str = "info:rules";

fn welcome_keyboard(donate_url: Option<&str>) -> InlineKeyboardMarkup {
    let mut rows = vec![vec![InlineKeyboardButton::callback(
        "Правила и как играть",
        INFO_RULES_CALLBACK,
    )]];
    if let Some(url) = donate_url.and_then(|u| reqwest::Url::parse(u).ok()) {
        rows.push(vec![InlineKeyboardButton::url("Поддержать бота", url)]);
    }
    InlineKeyboardMarkup::new(rows)
}

fn rules_guide_html(donate_url: Option<&str>) -> String {
    match donate_url {
        Some(url) => format!(
            "{RULES_GUIDE}\n\nПомочь оплатить работу ИИ: <a href=\"{0}\">{0}</a>",
            escape_html(url)
        ),
        None => RULES_GUIDE.to_owned(),
    }
}

#[allow(unreachable_code)]
mod commands {
    use teloxide::utils::command::BotCommands;

    #[derive(BotCommands, Clone)]
    #[command(rename_rule = "snake_case")]
    pub enum Command {
        #[command(description = "приветствие и быстрый старт")]
        Start(String),
        #[command(description = "правила игры и команды")]
        Help,
        #[command(description = "правила игры простым языком")]
        Rules,
        #[command(description = "новое приключение (можно указать тему или старт)")]
        NewOneshot(String),
        #[command(description = "вступить в игру или выбрать класс")]
        Join(String),
        #[command(description = "карточка вашего героя (HP, AC, характеристики, снаряжение)")]
        Hero,
        #[command(description = "переименовать вашего героя")]
        Rename(String),
        #[command(description = "поставить героя на паузу")]
        Pause,
        #[command(description = "вернуться в игру и узнать новости")]
        Resume,
        #[command(description = "кто сходил и сколько времени осталось")]
        Status,
        #[command(description = "короткая сводка прошлых событий")]
        Summary,
        #[command(description = "карта текущей сцены")]
        Map,
        #[command(description = "продлить срок хода (+6ч)")]
        Extend,
        #[command(description = "скачать историю партии")]
        Export,
        #[command(description = "автоуборка служебных сообщений (/cleanup 300 или /cleanup выкл)")]
        Cleanup(String),
        #[command(description = "последние обновления бота")]
        Changelog,
        #[command(description = "вкл/выкл анонсы обновлений в чате")]
        ChangelogPost,
        #[command(description = "статус анонсов обновлений")]
        ChangelogStatus,
        #[command(description = "привязать партию к текущему топику")]
        Topic,
        #[command(description = "устроить короткий или долгий привал")]
        Rest,
        #[command(description = "вкл/выкл ролевые теги участников (/tags on|off)")]
        Tags(String),
        #[command(description = "поддержать проект или купить кредиты Stars")]
        Donate,
        #[command(
            rename = "paysupport",
            description = "поддержка по оплате Telegram Stars"
        )]
        PaySupport,
        #[command(description = "условия использования бота")]
        Terms,
        #[command(description = "настроить свой API-ключ (только в личке)")]
        Byok(String),
        #[command(description = "возврат оплаты Stars (только администратор)")]
        Refund(String),
        #[command(description = "короткая подача постов (/brief on|off)")]
        Brief(String),
    }
}

pub use commands::Command;

const BILLING_ALERT_COOLDOWN_MS: u64 = 30 * 60 * 1_000;
const DEAD_OUTBOX_ALERT_COOLDOWN_MS: u64 = 15 * 60 * 1_000;

fn sanitize_donate_url(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    let parsed = reqwest::Url::parse(&trimmed).ok()?;
    matches!(parsed.scheme(), "https" | "http").then(|| parsed.to_string())
}

struct TaskDrain {
    tx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<()>>>,
    rx: Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<()>>>,
}

impl TaskDrain {
    fn new() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            tx: std::sync::Mutex::new(Some(tx)),
            rx: Mutex::new(Some(rx)),
        }
    }

    fn spawn<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let permit = self.tx.lock().ok().and_then(|g| g.clone());
        tokio::spawn(async move {
            let _permit = permit;
            fut.await;
        });
    }

    async fn close_and_wait(&self, max_wait: Duration) {
        if let Ok(mut g) = self.tx.lock() {
            g.take();
        }
        if let Some(mut rx) = self.rx.lock().await.take() {
            let _ = tokio::time::timeout(max_wait, rx.recv()).await;
        }
    }
}

struct GenerationChatGuard {
    chats: Arc<std::sync::Mutex<HashSet<i64>>>,
    chat_id: i64,
}

impl Drop for GenerationChatGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.chats.lock() {
            guard.remove(&self.chat_id);
        }
    }
}

type ServiceMessageRing = (VecDeque<(i64, i32)>, HashSet<(i64, i32)>);

pub struct BotContext {
    pub coordinator: Arc<TurnCoordinator>,
    pub metrics: Arc<Metrics>,
    pub cleanup: Arc<CleanupTracker>,
    pub stakes_messages: Mutex<HashMap<(CampaignId, UserId, WindowId), MessageId>>,
    service_messages: Mutex<ServiceMessageRing>,
    resolving_campaigns: Mutex<HashMap<CampaignId, Arc<Mutex<()>>>>,
    generating_chats: Arc<std::sync::Mutex<HashSet<i64>>>,
    tasks: TaskDrain,
    bot_id: OnceLock<teloxide::types::UserId>,
    bot_username: OnceLock<String>,
    /// Optional validated HTTP(S) donation URL shown on billing exhaustion and `/start` / `/rules`.
    pub donate_url: Option<String>,
    /// Optional Telegram chat/topic for admin alerts (e.g. LLM balance/quota exhausted or dead outbox).
    pub admin_alert_target: Option<ChatTarget>,
    /// Disabled-by-default Telegram Stars (`XTR`) & BYOK config.
    pub monetization: crate::v012::MonetizationConfig,
    /// Global switch for compact v0.13.0 short delivery (`SHORT_DELIVERY_ENABLED`).
    pub short_delivery_enabled: bool,
    last_billing_alert_ms: AtomicU64,
    last_dead_outbox_alert_ms: AtomicU64,
}

impl BotContext {
    #[must_use]
    pub fn new(coordinator: Arc<TurnCoordinator>, metrics: Arc<Metrics>) -> Self {
        Self {
            coordinator,
            metrics,
            cleanup: Arc::new(CleanupTracker::new()),
            stakes_messages: Mutex::new(HashMap::new()),
            service_messages: Mutex::new((VecDeque::new(), HashSet::new())),
            resolving_campaigns: Mutex::new(HashMap::new()),
            generating_chats: Arc::new(std::sync::Mutex::new(HashSet::new())),
            tasks: TaskDrain::new(),
            bot_id: OnceLock::new(),
            bot_username: OnceLock::new(),
            donate_url: None,
            admin_alert_target: None,
            monetization: crate::v012::MonetizationConfig::default(),
            short_delivery_enabled: true,
            last_billing_alert_ms: AtomicU64::new(0),
            last_dead_outbox_alert_ms: AtomicU64::new(0),
        }
    }

    #[must_use]
    pub fn with_short_delivery_enabled(mut self, enabled: bool) -> Self {
        self.short_delivery_enabled = enabled;
        self
    }

    #[must_use]
    pub fn with_monetization(mut self, cfg: crate::v012::MonetizationConfig) -> Self {
        self.monetization = cfg;
        self
    }

    fn set_bot_username(&self, username: String) {
        let _ = self.bot_username.set(username);
    }

    fn bot_username(&self) -> Option<&str> {
        self.bot_username.get().map(String::as_str)
    }

    #[must_use]
    pub fn with_donate_url(mut self, url: Option<String>) -> Self {
        self.donate_url = sanitize_donate_url(url);
        self
    }

    #[must_use]
    pub fn with_admin_alert_target(mut self, chat_id: Option<i64>, thread_id: Option<i32>) -> Self {
        self.admin_alert_target = chat_id.map(|cid| ChatTarget::from_db(cid, thread_id));
        self
    }

    fn set_bot_id(&self, id: teloxide::types::UserId) {
        let _ = self.bot_id.set(id);
    }

    fn bot_id(&self) -> Option<teloxide::types::UserId> {
        self.bot_id.get().copied()
    }

    fn try_begin_generation(&self, chat_id: i64) -> Option<GenerationChatGuard> {
        let mut guard = self.generating_chats.lock().ok()?;
        if guard.insert(chat_id) {
            Some(GenerationChatGuard {
                chats: Arc::clone(&self.generating_chats),
                chat_id,
            })
        } else {
            None
        }
    }

    async fn track_service_message(&self, chat: ChatId, msg_id: MessageId) {
        let mut guard = self.service_messages.lock().await;
        let key = (chat.0, msg_id.0);
        if guard.1.insert(key) {
            guard.0.push_back(key);
            while guard.0.len() > 2048 {
                if let Some(oldest) = guard.0.pop_front() {
                    guard.1.remove(&oldest);
                }
            }
        }
    }

    async fn is_service_message(&self, chat: ChatId, msg_id: MessageId) -> bool {
        self.service_messages
            .lock()
            .await
            .1
            .contains(&(chat.0, msg_id.0))
    }

    async fn campaign_resolve_lock(&self, campaign_id: &CampaignId) -> Arc<Mutex<()>> {
        let mut map = self.resolving_campaigns.lock().await;
        if map.len() >= 512 {
            map.retain(|_, lock| Arc::strong_count(lock) > 1);
        }
        Arc::clone(
            map.entry(campaign_id.clone())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    }

    fn claim_billing_alert_slot(&self, now: u64) -> Option<u64> {
        let prev = self.last_billing_alert_ms.load(Ordering::Relaxed);
        if prev != 0 && now.saturating_sub(prev) < BILLING_ALERT_COOLDOWN_MS {
            return None;
        }
        self.last_billing_alert_ms
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .ok()
            .map(|_| prev)
    }

    fn rollback_billing_alert_slot(&self, prev: u64) {
        self.last_billing_alert_ms.store(prev, Ordering::SeqCst);
    }

    fn claim_dead_outbox_alert_slot(&self, now: u64) -> Option<u64> {
        let prev = self.last_dead_outbox_alert_ms.load(Ordering::Relaxed);
        if prev != 0 && now.saturating_sub(prev) < DEAD_OUTBOX_ALERT_COOLDOWN_MS {
            return None;
        }
        self.last_dead_outbox_alert_ms
            .compare_exchange(prev, now, Ordering::SeqCst, Ordering::Relaxed)
            .ok()
            .map(|_| prev)
    }

    fn rollback_dead_outbox_alert_slot(&self, prev: u64) {
        self.last_dead_outbox_alert_ms.store(prev, Ordering::SeqCst);
    }
}

struct TypingGuard {
    handle: tokio::task::JoinHandle<()>,
}

impl TypingGuard {
    fn start(bot: &TgBot, target: ChatTarget, metrics: Arc<Metrics>) -> Self {
        let bot = bot.clone();
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(4));
            for _ in 0..35 {
                interval.tick().await;
                let mut req = bot.send_chat_action(target.chat_id, ChatAction::Typing);
                if let Some(thread_id) = target.thread_id {
                    req = req.message_thread_id(thread_id);
                }
                let _ = observe_tg(&metrics, "sendChatAction", req.send()).await;
            }
        });
        Self { handle }
    }
}

impl Drop for TypingGuard {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn schedule_service_cleanup(bot: &TgBot, ctx: &BotContext, chat: ChatId, msg_id: MessageId) {
    ctx.track_service_message(chat, msg_id).await;
    let secs = match ctx.coordinator.storage.get_chat_settings(chat.0).await {
        Ok(s) => s.auto_cleanup_secs,
        Err(err) => {
            tracing::debug!(
                chat_id = redact_chat_id_for_log(chat.0),
                error = %err,
                "get_chat_settings failed; skipping service auto-cleanup"
            );
            return;
        }
    };
    if secs > 0 {
        ctx.cleanup
            .schedule_delete(
                bot.clone(),
                ctx.metrics.clone(),
                chat,
                msg_id,
                Duration::from_secs(secs),
            )
            .await;
    }
}

async fn schedule_error_cleanup(bot: &TgBot, ctx: &BotContext, chat: ChatId, msg_id: MessageId) {
    ctx.track_service_message(chat, msg_id).await;
    let chat_secs = match ctx.coordinator.storage.get_chat_settings(chat.0).await {
        Ok(s) => s.auto_cleanup_secs,
        Err(err) => {
            tracing::debug!(
                chat_id = redact_chat_id_for_log(chat.0),
                error = %err,
                "get_chat_settings failed; skipping error auto-cleanup"
            );
            return;
        }
    };
    if chat_secs > 0 {
        let secs = chat_secs.min(EPHEMERAL_ERROR_SECS);
        ctx.cleanup
            .schedule_delete(
                bot.clone(),
                ctx.metrics.clone(),
                chat,
                msg_id,
                Duration::from_secs(secs),
            )
            .await;
    }
}

/// True ONLY when an anonymous group admin posts as this exact group (`sender_chat == chat` AND
/// Telegram's anonymous admin proxy user `1087968824`), preventing linked-channel privilege escalation.
fn is_anonymous_group_admin(msg: &Message) -> bool {
    if msg.chat.is_private() {
        return false;
    }
    msg.sender_chat
        .as_ref()
        .is_some_and(|sc| sc.id == msg.chat.id)
        && msg
            .from
            .as_ref()
            .is_some_and(|u| u.id.0 == ANONYMOUS_ADMIN_BOT_ID)
}

/// True for any non-personal group sender (anonymous admin or send-as-channel) that cannot own a hero.
fn is_non_personal_group_sender(msg: &Message) -> bool {
    if msg.chat.is_private() {
        return false;
    }
    msg.sender_chat.is_some()
        || msg
            .from
            .as_ref()
            .is_some_and(|u| u.id.0 == ANONYMOUS_ADMIN_BOT_ID)
}

async fn is_chat_admin(
    bot: &TgBot,
    metrics: &Metrics,
    msg: &Message,
    user_id: teloxide::types::UserId,
) -> bool {
    if msg.chat.is_private() || is_anonymous_group_admin(msg) {
        return true;
    }
    observe_tg(
        metrics,
        "getChatMember",
        bot.get_chat_member(msg.chat.id, user_id).send(),
    )
    .await
    .is_ok_and(|member| member.is_privileged())
}

fn chat_meta(chat: &teloxide::types::Chat) -> (ChatTypeLabel, &'static str, Option<&str>) {
    if chat.is_private() {
        (ChatTypeLabel::Private, "private", chat.username())
    } else if chat.is_supergroup() {
        (ChatTypeLabel::Supergroup, "supergroup", chat.title())
    } else if chat.is_group() {
        (ChatTypeLabel::Group, "group", chat.title())
    } else {
        (ChatTypeLabel::Channel, "channel", chat.title())
    }
}

fn extract_natural_d20(roll: &dnd_domain::dice::RollResult) -> Option<u8> {
    roll.natural_d20().and_then(|v| u8::try_from(v).ok())
}

const fn cmd_label(cmd: &Command) -> CommandLabel {
    match cmd {
        Command::Start(_) => CommandLabel::Start,
        Command::Help => CommandLabel::Help,
        Command::Rules => CommandLabel::Rules,
        Command::NewOneshot(_) => CommandLabel::NewOneshot,
        Command::Join(_) => CommandLabel::Join,
        Command::Hero => CommandLabel::Hero,
        Command::Rename(_) => CommandLabel::Rename,
        Command::Pause => CommandLabel::Pause,
        Command::Resume => CommandLabel::Resume,
        Command::Status => CommandLabel::Status,
        Command::Summary => CommandLabel::Summary,
        Command::Map => CommandLabel::Map,
        Command::Extend => CommandLabel::Extend,
        Command::Export => CommandLabel::Export,
        Command::Cleanup(_) => CommandLabel::Cleanup,
        Command::Changelog => CommandLabel::Changelog,
        Command::ChangelogPost => CommandLabel::ChangelogPost,
        Command::ChangelogStatus => CommandLabel::ChangelogStatus,
        Command::Topic => CommandLabel::Topic,
        Command::Rest => CommandLabel::Rest,
        Command::Tags(_) => CommandLabel::Tags,
        Command::Donate => CommandLabel::Donate,
        Command::PaySupport => CommandLabel::PaySupport,
        Command::Terms => CommandLabel::Terms,
        Command::Byok(_) => CommandLabel::Byok,
        Command::Refund(_) => CommandLabel::Refund,
        Command::Brief(_) => CommandLabel::Brief,
    }
}

fn friendly_error_message(err: &str) -> &'static str {
    if err.contains("llm:") || err.contains("provider") || err.contains("truncated") {
        "ИИ-мастер временно не смог ответить. Попробуйте еще раз чуть позже."
    } else if err.contains("not a member") {
        "Вы еще не в партии. Нажмите кнопку героя или введите /join."
    } else if err.contains("window is not open") || err.contains("no open") {
        "Этот ход уже закрыт или обновлен. Проверьте /status."
    } else if err.contains("current oneshot changed") {
        "Партия или ход уже изменились. Проверьте /status."
    } else if err.contains("oneshot is still resolving") {
        "Мастер еще подводит итог текущего хода. Дождитесь ответа."
    } else if err.contains("only a campaign DM") {
        "Это действие доступно только ведущему партии."
    } else if err.contains("paused") {
        "Ваш герой сейчас на паузе. Вернуться: /resume."
    } else if err.contains("scenario generation is already in progress") {
        "Приключение уже генерируется для этого чата, подождите несколько секунд."
    } else if err.contains("scenario generation failed") {
        "Не удалось собрать корректное приключение. Активная партия не затронута. Попробуйте еще раз или запустите /new_oneshot старт."
    } else if err.contains("already locked") {
        "Бросок по этому действию уже зафиксирован. Посмотрите /status, кого еще ждет партия, или дождитесь итога."
    } else if err.contains("no action recorded") {
        "Заявка обновилась или не найдена. Подтвердите свежую карточку ставок или отправьте действие заново."
    } else if err.contains("roll required") {
        "Для этого действия требуется бросок кубика или выбор безопасного варианта."
    } else if err.contains("hero name must be") {
        "Имя героя должно быть от 2 до 32 символов."
    } else {
        "Не удалось выполнить действие. Проверьте /status и попробуйте еще раз."
    }
}

fn v012_callback_alert(err: &EngineError) -> String {
    match err {
        EngineError::InvalidToolArgs(msg) => {
            let trimmed = msg.trim();
            let mut chars = trimmed.chars();
            match chars.next() {
                Some(first) => {
                    let mut out: String = first.to_uppercase().collect();
                    out.push_str(chars.as_str());
                    out.chars().take(190).collect()
                }
                None => "Не удалось выполнить действие.".to_owned(),
            }
        }
        other => friendly_error_message(&other.to_string()).to_owned(),
    }
}

fn is_billing_exhausted_str(err: &str) -> bool {
    err.contains("billing or quota exhausted")
}

fn format_billing_exhausted_html(donate_url: Option<&str>, has_admin_alert: bool) -> String {
    match donate_url {
        Some(url) => format!(
            "У ИИ-мастера закончились средства на работу ИИ. Ход не потерян, попробуйте чуть позже.\n\n\
             Помочь оплатить работу ИИ: <a href=\"{0}\">{0}</a>",
            escape_html(url)
        ),
        None if has_admin_alert => {
            "У ИИ-мастера закончились средства на работу ИИ. Ход не потерян, администратор уже уведомлен."
                .to_owned()
        }
        None => {
            "У ИИ-мастера закончились средства на работу ИИ. Ход не потерян, попробуйте чуть позже."
                .to_owned()
        }
    }
}

async fn maybe_notify_admin_billing_exhausted(
    bot: &TgBot,
    ctx: &BotContext,
    origin: ChatTarget,
    raw_err: &str,
) {
    let Some(admin_target) = ctx.admin_alert_target else {
        return;
    };
    let Some(prev_slot) = ctx.claim_billing_alert_slot(now_ms()) else {
        return;
    };
    let snippet: String = raw_err.chars().take(240).collect();
    let mut alert = format!(
        "<b>Ironscribe: закончился баланс или квота LLM API</b>\n\
         Модели: DM=<code>{}</code>, Router=<code>{}</code>\n\
         Чат: <code>{}</code>\n\
         Ответ API: <code>{}</code>",
        escape_html(&ctx.coordinator.dm_model),
        escape_html(&ctx.coordinator.router_model),
        origin.chat_id.0,
        escape_html(&snippet),
    );
    if let Some(url) = ctx.donate_url.as_deref() {
        let _ = write!(
            alert,
            "\nСсылка на донаты в чате: <a href=\"{0}\">{0}</a>",
            escape_html(url)
        );
    }
    if let Err(err) = send_text_html(bot, &ctx.metrics, admin_target, &alert, None).await {
        ctx.rollback_billing_alert_slot(prev_slot);
        tracing::warn!(error = %err, "failed to send admin billing alert");
    }
}

async fn maybe_notify_admin_dead_outbox(
    bot: &TgBot,
    ctx: &BotContext,
    delivery_id: &str,
    chat_id: i64,
    raw_err: &str,
) {
    let Some(admin_target) = ctx.admin_alert_target else {
        return;
    };
    let Some(prev_slot) = ctx.claim_dead_outbox_alert_slot(now_ms()) else {
        return;
    };
    let snippet: String = raw_err.chars().take(240).collect();
    let alert = format!(
        "<b>Ironscribe: доставка итога хода переведена в dead-letter</b>\n\
         Outbox ID: <code>{}</code>\n\
         Чат: <code>{}</code>\n\
         Последняя ошибка: <code>{}</code>",
        escape_html(delivery_id),
        chat_id,
        escape_html(&snippet),
    );
    if let Err(err) = send_text_html(bot, &ctx.metrics, admin_target, &alert, None).await {
        ctx.rollback_dead_outbox_alert_slot(prev_slot);
        tracing::warn!(error = %err, "failed to send admin dead-outbox alert");
    }
}

async fn report_error_with_ctx<E: std::fmt::Display>(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    err: E,
) -> ResponseResult<()> {
    let raw = err.to_string();
    tracing::warn!("bot error: {raw}");
    if is_billing_exhausted_str(&raw) {
        let html = format_billing_exhausted_html(
            ctx.donate_url.as_deref(),
            ctx.admin_alert_target.is_some(),
        );
        let _ = send_text_html(bot, &ctx.metrics, target, &html, None).await;
        maybe_notify_admin_billing_exhausted(bot, ctx, target, &raw).await;
        return Ok(());
    }
    if let Ok(sent) = send_text_html(
        bot,
        &ctx.metrics,
        target,
        friendly_error_message(&raw),
        None,
    )
    .await
    {
        schedule_error_cleanup(bot, ctx, target.chat_id, sent.id).await;
    }
    Ok(())
}

macro_rules! try_or_report {
    ($res:expr, $bot:expr, $target:expr, $ctx:expr) => {
        match $res {
            Ok(value) => value,
            Err(err) => return report_error_with_ctx(&$bot, $target, &$ctx, err).await,
        }
    };
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

fn to_domain_user(tg_user_id: u64) -> UserId {
    UserId(i64::try_from(tg_user_id).unwrap_or(0))
}

fn short_token() -> String {
    let raw = Uuid::new_v4().simple().to_string();
    raw[..16].to_string()
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= max_chars {
        return trimmed;
    }
    let keep = max_chars.saturating_sub(3);
    let mut out = String::with_capacity(keep + 3);
    out.extend(trimmed.chars().take(keep));
    out.push_str("...");
    out
}

#[must_use]
pub fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[must_use]
pub fn utf16_len(input: &str) -> usize {
    input.encode_utf16().count()
}

/// Split plain text / Markdown lines so every chunk fits within `max_utf16` UTF-16 code units
/// (Telegram's 4096 UTF-16 limit). Never slices inside a UTF-8 codepoint.
#[must_use]
pub fn chunk_message(text: &str, max_utf16: usize) -> Vec<String> {
    let max = max_utf16.max(2);
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_u16 = 0usize;

    for line in text.split('\n') {
        let line_u16 = utf16_len(line);
        if line_u16 <= max {
            let extra = usize::from(!current.is_empty());
            if !current.is_empty() && current_u16 + extra + line_u16 > max {
                chunks.push(std::mem::take(&mut current));
                current_u16 = 0;
            }
            if !current.is_empty() {
                current.push('\n');
                current_u16 += 1;
            }
            current.push_str(line);
            current_u16 += line_u16;
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_u16 = 0;
        }
        let mut rest = line;
        while !rest.is_empty() {
            let mut acc = 0usize;
            let mut cut_byte = 0usize;
            let mut last_ws_byte = None;
            for (idx, ch) in rest.char_indices() {
                let ch_u16 = ch.len_utf16();
                if acc + ch_u16 > max {
                    break;
                }
                acc += ch_u16;
                cut_byte = idx + ch.len_utf8();
                if ch.is_whitespace() {
                    last_ws_byte = Some(cut_byte);
                }
            }
            if cut_byte == 0 {
                // Guarantee forward progress even if `max` were smaller than one surrogate pair.
                cut_byte = rest.chars().next().map_or(rest.len(), char::len_utf8);
            } else if cut_byte < rest.len()
                && let Some(ws) = last_ws_byte
                && ws * 2 >= cut_byte
            {
                cut_byte = ws;
            }
            let part = rest[..cut_byte].trim_end();
            if !part.is_empty() {
                chunks.push(part.to_owned());
            }
            rest = rest[cut_byte..].trim_start();
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// Chunk raw DM Markdown BEFORE HTML rendering so `<b>`/`<i>`/`<code>` tags and HTML entities
/// are never torn across message boundaries, while staying within `max_utf16` UTF-16 units.
#[must_use]
pub fn render_dm_html_chunks(markdown: &str, max_utf16: usize) -> Vec<String> {
    fn render_bounded(raw: &str, max_utf16: usize, budget: usize, out: &mut Vec<String>) {
        let html = render_dm_html(raw);
        if utf16_len(&html) <= max_utf16 || budget <= 16 {
            if !html.trim().is_empty() {
                out.push(html);
            }
            return;
        }
        let next_budget = (budget / 2).max(16);
        let sub = chunk_message(raw, next_budget);
        if sub.len() <= 1 {
            if !html.trim().is_empty() {
                out.push(html);
            }
            return;
        }
        for piece in sub {
            render_bounded(&piece, max_utf16, next_budget, out);
        }
    }

    let raw_budget = (max_utf16.saturating_mul(3) / 4)
        .max(64)
        .min(max_utf16.max(16));
    let mut rendered_blocks = Vec::new();
    for raw_chunk in chunk_message(markdown, raw_budget) {
        render_bounded(&raw_chunk, max_utf16, raw_budget, &mut rendered_blocks);
    }
    pack_html_blocks(&rendered_blocks, max_utf16)
}

/// Pack already-balanced HTML blocks separated by newlines without cutting inside any block's tags.
#[must_use]
fn pack_html_blocks(blocks: &[String], max_utf16: usize) -> Vec<String> {
    let max = max_utf16.max(2);
    let mut out = Vec::new();
    let mut current = String::new();
    let mut current_u16 = 0usize;

    for block in blocks {
        if block.trim().is_empty() {
            continue;
        }
        let block_u16 = utf16_len(block);
        if block_u16 <= max {
            let extra = usize::from(!current.is_empty());
            if !current.is_empty() && current_u16 + extra + block_u16 > max {
                if current.trim().is_empty() {
                    current.clear();
                } else {
                    out.push(std::mem::take(&mut current));
                }
                current_u16 = 0;
            }
            if !current.is_empty() {
                current.push('\n');
                current_u16 += 1;
            }
            current.push_str(block);
            current_u16 += block_u16;
            continue;
        }
        // Oversized single block: pack line-by-line (each formatted line has balanced tags).
        for line in block.split('\n') {
            let line_u16 = utf16_len(line);
            let extra = usize::from(!current.is_empty());
            if !current.is_empty() && current_u16 + extra + line_u16 > max {
                if current.trim().is_empty() {
                    current.clear();
                } else {
                    out.push(std::mem::take(&mut current));
                }
                current_u16 = 0;
            }
            if line_u16 <= max {
                if !current.is_empty() {
                    current.push('\n');
                    current_u16 += 1;
                }
                current.push_str(line);
                current_u16 += line_u16;
            } else {
                // Extreme fallback for an unbreakable >max line: strip HTML tags and escape plain
                // chunks so Telegram HTML parser never sees a torn tag or entity.
                let plain = strip_html_tags(line);
                let plain_budget = (max / 6).max(16);
                for part in chunk_message(&plain, plain_budget) {
                    let escaped = escape_html(&part);
                    if !escaped.trim().is_empty() {
                        out.push(escaped);
                    }
                }
            }
        }
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

pub(crate) fn fmt_msk(ms: u64) -> String {
    let secs = ms.div_euclid(1_000) + 3 * 3_600;
    let days = secs.div_euclid(86_400);
    let time_of_day = secs.rem_euclid(86_400);
    let (h, m) = (time_of_day / 3_600, time_of_day % 3_600 / 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{day:02}.{month:02}.{year:04} {h:02}:{m:02} МСК")
}

fn fmt_remaining(deadline_ms: u64, now: u64) -> String {
    let left_s = deadline_ms.saturating_sub(now) / 1_000;
    if left_s == 0 {
        return "время вышло".to_owned();
    }
    let (h, m, s) = (left_s / 3_600, left_s % 3_600 / 60, left_s % 60);
    if h > 0 {
        format!("{h}ч {m}м")
    } else {
        format!("{m}м {s}с")
    }
}

const fn kind_label(kind: WindowKind) -> &'static str {
    match kind {
        WindowKind::Action => "действие",
        WindowKind::Vote => "голосование",
    }
}

fn format_stakes_card(hero_name: Option<&str>, stakes: &StakesProposal) -> String {
    let heading = match hero_name {
        Some(name) if !name.trim().is_empty() => {
            format!("<b>Ставки · {}</b>", escape_html(name))
        }
        _ => "<b>Ставки за действие</b>".to_owned(),
    };
    let mut card = format!(
        "{heading}\nПонял так: {}\n",
        escape_html(&stakes.understood_intent),
    );
    if let Some(leverage) = stakes.leverage_label.as_deref() {
        let _ = writeln!(card, "Бонус за находчивость: {}", escape_html(leverage));
    }
    if let Some(label) = stakes.check_label.as_deref() {
        let _ = writeln!(card, "Проверка: {}", escape_html(label));
    }
    if stakes.requires_roll() {
        if let Some(formula) = &stakes.formula {
            let formula_html = escape_html(&formula.to_string());
            if let Some(breakdown) = stakes.formula_breakdown.as_deref() {
                let _ = writeln!(
                    card,
                    "Формула: <code>{formula_html}</code> ({})",
                    escape_html(breakdown)
                );
            } else {
                let _ = writeln!(card, "Формула: <code>{formula_html}</code>");
            }
        }
        if let Some(dc) = stakes.dc {
            if let Some(difficulty) = stakes.difficulty_label.as_deref() {
                let _ = writeln!(card, "Цель: DC {dc} ({})", escape_html(difficulty));
            } else {
                let _ = writeln!(card, "Цель: DC {dc}");
            }
        }
        if !stakes.failure_cost.is_empty() {
            let _ = writeln!(card, "Цена провала: {}", escape_html(&stakes.failure_cost));
        }
        if stakes.safe_fallback.is_empty() {
            card.push_str("<i>Обещание мастера: последствия провала не жестче названной цены.</i>");
        } else {
            let _ = writeln!(
                card,
                "Безопасный вариант: {}",
                escape_html(&stakes.safe_fallback)
            );
            card.push_str(
                "<i>Обещание мастера: последствия провала не жестче названной цены; осторожный вариант может стоить времени.</i>",
            );
        }
    } else {
        card.push_str("<i>Бросок не нужен: действие выполнится без риска.</i>");
    }
    card
}

fn slot_label(names: &HashMap<UserId, String>, user: UserId) -> String {
    names
        .get(&user)
        .map_or_else(|| format!("Игрок {}", user.0), |n| escape_html(n))
}

fn slot_mention_label(names: &HashMap<UserId, String>, user: UserId, ping: bool) -> String {
    let label = slot_label(names, user);
    if ping && user.0 > 0 {
        format!("<a href=\"tg://user?id={}\">{label}</a>", user.0)
    } else {
        label
    }
}

fn vote_option_label(window: &ActionWindow, user: UserId) -> Option<String> {
    let vote = window.vote.as_ref()?;
    let option_id = vote.votes.get(&user)?;
    let label = vote
        .options
        .iter()
        .find(|opt| opt.id == *option_id)
        .map_or(option_id.as_str(), |opt| opt.label.as_str());
    Some(escape_html(label))
}

fn format_scoreboard(window: &ActionWindow, names: &HashMap<UserId, String>) -> String {
    let title = if window.kind == WindowKind::Vote {
        "Кто проголосовал"
    } else {
        "Кто сходил"
    };
    let mut out = format!("<b>{title}</b>, срок до {}\n", fmt_msk(window.deadline_ms));
    for (user, state) in &window.slots {
        let line = if window.kind == WindowKind::Vote {
            if let PlayerSlotState::Paused { missed_streak } = state {
                format!("на паузе (пропущено: {missed_streak})")
            } else if let Some(choice) = vote_option_label(window, *user) {
                format!("проголосовал: {choice}")
            } else {
                "ждем голос".to_string()
            }
        } else {
            match state {
                PlayerSlotState::Pending => "ждем ход".to_string(),
                PlayerSlotState::Paused { missed_streak } => {
                    if *missed_streak > 0 {
                        format!("на паузе (пропущено: {missed_streak})")
                    } else {
                        "на паузе".to_string()
                    }
                }
                PlayerSlotState::ActionRecorded {
                    text,
                    locked_roll,
                    ready,
                    ..
                } => {
                    let preview = escape_html(&truncate_preview(text, MAX_STATUS_PREVIEW_CHARS));
                    if let Some(roll) = locked_roll {
                        format!("готово, бросок {}", roll.total)
                    } else if *ready {
                        format!("готово: {preview}")
                    } else {
                        format!("ждет броска: {preview}")
                    }
                }
            }
        };
        let label = slot_label(names, *user);
        let _ = writeln!(out, "{label}: {line}");
    }
    if let Some(vote) = &window.vote {
        let _ = writeln!(out, "Голосование: {}", escape_html(&vote.prompt));
        for option in &vote.options {
            let _ = writeln!(out, "- {}", escape_html(&option.label));
        }
    }
    let _ = writeln!(
        out,
        "Осталось: {}",
        fmt_remaining(window.deadline_ms, now_ms())
    );
    out
}

fn format_waiting_summary(
    window: &ActionWindow,
    names: &HashMap<UserId, String>,
    ping_waiting: bool,
) -> String {
    let mut ready = Vec::new();
    let mut waiting = Vec::new();
    let mut paused = Vec::new();
    let ready_label = match window.kind {
        WindowKind::Action => {
            for (user, state) in &window.slots {
                match state {
                    PlayerSlotState::ActionRecorded { ready: true, .. } => {
                        ready.push(slot_label(names, *user));
                    }
                    PlayerSlotState::Paused { .. } => paused.push(slot_label(names, *user)),
                    PlayerSlotState::Pending
                    | PlayerSlotState::ActionRecorded { ready: false, .. } => {
                        waiting.push(slot_mention_label(names, *user, ping_waiting));
                    }
                }
            }
            "Готовы"
        }
        WindowKind::Vote => {
            for (user, state) in &window.slots {
                if matches!(state, PlayerSlotState::Paused { .. }) {
                    paused.push(slot_label(names, *user));
                } else if window
                    .vote
                    .as_ref()
                    .is_some_and(|vote| vote.votes.contains_key(user))
                {
                    ready.push(slot_label(names, *user));
                } else {
                    waiting.push(slot_mention_label(names, *user, ping_waiting));
                }
            }
            "Проголосовали"
        }
    };
    let mut parts = Vec::new();
    if !ready.is_empty() {
        parts.push(format!("{ready_label}: {}", ready.join(", ")));
    }
    if !waiting.is_empty() {
        parts.push(format!("Ждем: {}", waiting.join(", ")));
    }
    if !paused.is_empty() {
        parts.push(format!("На паузе: {}", paused.join(", ")));
    }
    parts.join(" · ")
}

async fn load_player_names(ctx: &BotContext, campaign_id: &CampaignId) -> HashMap<UserId, String> {
    ctx.coordinator
        .storage
        .list_characters(campaign_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.owner, c.name))
        .collect()
}

fn find_marker_close(chars: &[char], from: usize, len: usize) -> Option<usize> {
    if chars.len() < len || from + len > chars.len() {
        return None;
    }
    let last_start = chars.len() - len;
    (from..=last_start).find(|&j| {
        if len == 1 {
            chars[j] == '*'
                && j > 0
                && chars[j - 1] != ' '
                && chars[j - 1] != '*'
                && chars.get(j + 1) != Some(&'*')
        } else {
            chars[j..j + len].iter().all(|&c| c == '*')
        }
    })
}

fn convert_markers(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let (open_len, open_tag, close_tag) = if chars[i] == '*'
            && chars.get(i + 1) == Some(&'*')
            && chars.get(i + 2) == Some(&'*')
        {
            (3, "<b><i>", "</i></b>")
        } else if chars[i] == '*' && chars.get(i + 1) == Some(&'*') {
            (2, "<b>", "</b>")
        } else if chars[i] == '*' && chars.get(i + 1).is_some_and(|c| *c != ' ' && *c != '*') {
            (1, "<i>", "</i>")
        } else {
            out.push(chars[i]);
            i += 1;
            continue;
        };
        if let Some(close) = find_marker_close(&chars, i + open_len, open_len) {
            let inner: String = chars[i + open_len..close].iter().collect();
            out.push_str(open_tag);
            out.push_str(&convert_markers(&inner));
            out.push_str(close_tag);
            i = close + open_len;
        } else {
            out.push_str(&"*".repeat(open_len));
            i += open_len;
        }
    }
    out
}

fn render_inline_dm(line: &str) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while let Some(open) = rest.find('`') {
        let (text, after_open) = rest.split_at(open);
        let after_open = &after_open[1..];
        out.push_str(&convert_markers(&escape_html(text)));
        if let Some(close) = after_open.find('`') {
            let (code, tail) = after_open.split_at(close);
            out.push_str("<code>");
            out.push_str(&escape_html(code));
            out.push_str("</code>");
            rest = &tail[1..];
        } else {
            out.push('`');
            out.push_str(&convert_markers(&escape_html(after_open)));
            return out;
        }
    }
    out.push_str(&convert_markers(&escape_html(rest)));
    out
}

/// Safely render LLM DM prose into Telegram HTML: escapes `&`/`<`/`>`, drops
/// `***`/`---` rules, converts `**bold**`, `*italic*`, inline code, and
/// `#`/`##`/`###` headings into bold lines.
#[must_use]
pub fn render_dm_html(input: &str) -> String {
    input
        .split('\n')
        .map(|line| {
            if matches!(line.trim(), "***" | "---") {
                String::new()
            } else if let Some(inner) = line
                .trim_start()
                .strip_prefix("### ")
                .or_else(|| line.trim_start().strip_prefix("## "))
                .or_else(|| line.trim_start().strip_prefix("# "))
            {
                let cleaned = inner.replace("**", "");
                format!("<b>{}</b>", render_inline_dm(&cleaned))
            } else {
                render_inline_dm(line)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn without_turn_invitation(narration: &str) -> &str {
    let narration = narration.trim_end();
    ["Что делаете?", "Что делаешь?", "Что делаете дальше?"]
        .into_iter()
        .find_map(|prompt| {
            let prefix = narration.strip_suffix(prompt).or_else(|| {
                narration
                    .strip_suffix("**")?
                    .strip_suffix(prompt)?
                    .strip_suffix("**")
            })?;
            let text = prefix.trim_end();
            // Keep questions spoken by NPCs, such as a line ending in a quotation mark.
            (text.is_empty() || prefix.ends_with('\n') || text.ends_with(['.', '!', '?']))
                .then_some(text)
        })
        .unwrap_or(narration)
}

/// Build HTML-safe, UTF-16-bounded message chunks for a resolved turn.
fn format_resolution_chunks(res: &WindowResolution, is_private: bool) -> Vec<String> {
    let heading = if res.is_campaign_finished {
        "<b>Приключение завершено</b>"
    } else {
        "<b>Итог хода</b>"
    };
    let mut blocks = Vec::new();
    let narration_chunks = render_dm_html_chunks(
        without_turn_invitation(&res.narration),
        TELEGRAM_MAX_UTF16 - 128,
    );
    if narration_chunks.is_empty() {
        blocks.push(heading.to_owned());
    } else {
        for (idx, chunk) in narration_chunks.into_iter().enumerate() {
            if idx == 0 {
                blocks.push(format!("{heading}\n{chunk}"));
            } else {
                blocks.push(chunk);
            }
        }
    }

    if let Some(intro) = res.next_scene_intro.as_deref() {
        for chunk in render_dm_html_chunks(intro, TELEGRAM_MAX_UTF16 - 64) {
            blocks.push(format!("\n{chunk}"));
        }
    }
    if !res.roll_summaries.is_empty() {
        let mut rolls = String::from("\n<b>Броски</b>");
        for line in &res.roll_summaries {
            let _ = write!(rolls, "\n- <code>{}</code>", escape_html(line));
        }
        blocks.push(rolls);
    }
    if !res.state_changes.is_empty() {
        let mut changes = String::from("\n<b>Состояние отряда</b>");
        for change in &res.state_changes {
            let _ = write!(changes, "\n- {}", escape_html(change));
        }
        blocks.push(changes);
    }
    let mut footer = String::new();
    if let Some(summary) = &res.summary {
        let _ = writeln!(
            footer,
            "\nСводка эпизода #{} (/summary)",
            summary.episode_number
        );
    }
    if res.is_campaign_finished {
        footer.push_str(
            "\nИстория партии готова к выгрузке: /export. Начать новое приключение: /new_oneshot.",
        );
    } else if let Some(next) = &res.next_window {
        let _ = writeln!(
            footer,
            "Следующий ход ({}): до {}",
            kind_label(next.kind),
            fmt_msk(next.deadline_ms)
        );
        if next.kind == WindowKind::Action {
            if is_private {
                footer.push_str("\n<b>Что делаете?</b> (просто напишите действие)");
            } else {
                footer.push_str("\n<b>Что делаете?</b> (ответьте реплаем на это сообщение)");
            }
        }
    }
    if !footer.is_empty() {
        blocks.push(footer);
    }
    pack_html_blocks(&blocks, TELEGRAM_MAX_UTF16)
}

#[cfg(test)]
fn format_resolution(res: &WindowResolution) -> String {
    format_resolution_chunks(res, false).join("\n")
}

fn format_summary(summary: &EpisodeSummary) -> String {
    let mut out = format!("<b>Сводка эпизода #{}</b>\n", summary.episode_number);
    let active_leads: Vec<&dnd_domain::memory::EpistemicEntry> = summary
        .entries
        .iter()
        .filter(|entry| {
            !entry.resolved
                && (entry.pinned
                    || entry.hook_id.is_some()
                    || matches!(
                        entry.kind,
                        EntryKind::Intel | EntryKind::Promise | EntryKind::Lead
                    ))
        })
        .collect();
    if !active_leads.is_empty() {
        out.push_str("\n<b>Активные улики, коды и планы</b>\n");
        for entry in &active_leads {
            let _ = writeln!(out, "- {}", escape_html(&entry.text));
        }
    }
    let regular: Vec<&dnd_domain::memory::EpistemicEntry> = summary
        .entries
        .iter()
        .filter(|entry| {
            entry.resolved
                || (!entry.pinned
                    && entry.hook_id.is_none()
                    && !matches!(
                        entry.kind,
                        EntryKind::Intel | EntryKind::Promise | EntryKind::Lead
                    ))
        })
        .collect();
    if !regular.is_empty() {
        if !active_leads.is_empty() {
            out.push_str("\n<b>События и история</b>\n");
        }
        for entry in regular {
            let label = if entry.resolved {
                "Закрыто"
            } else {
                match entry.status {
                    EpistemicStatus::ObservedFact => "Факт",
                    EpistemicStatus::Hypothesis => "Предположение",
                    EpistemicStatus::OpenQuestion => "Открытый вопрос",
                }
            };
            let _ = writeln!(out, "- [{label}] {}", escape_html(&entry.text));
        }
    }
    out
}

async fn send_html_chunks(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    chunks: &[String],
    last_keyboard: Option<InlineKeyboardMarkup>,
    reply_to_first: Option<MessageId>,
) -> ResponseResult<Vec<MessageId>> {
    let mut ids = Vec::with_capacity(chunks.len());
    let total = chunks.len();
    for (idx, chunk) in chunks.iter().enumerate() {
        let kb = if idx + 1 == total {
            last_keyboard.clone()
        } else {
            None
        };
        let reply = if idx == 0 { reply_to_first } else { None };
        let sent = send_text_html_reply(bot, metrics, target, chunk, kb, reply).await?;
        ids.push(sent.id);
    }
    Ok(ids)
}

async fn send_html_chunked(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    html: &str,
) -> ResponseResult<Vec<MessageId>> {
    let chunks = pack_html_blocks(&[html.to_owned()], TELEGRAM_MAX_UTF16);
    send_html_chunks(bot, metrics, target, &chunks, None, None).await
}

async fn send_markdown_chunked(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    markdown: &str,
    reply_to_first: Option<MessageId>,
) -> ResponseResult<Vec<MessageId>> {
    let chunks = render_dm_html_chunks(markdown, TELEGRAM_MAX_UTF16);
    send_html_chunks(bot, metrics, target, &chunks, None, reply_to_first).await
}

async fn record_window_prompt_message(
    storage: &Arc<dyn Storage>,
    campaign_id: &CampaignId,
    window_id: &WindowId,
    msg_id: MessageId,
) {
    if let Err(err) = storage
        .set_window_scoreboard_message(campaign_id, window_id, msg_id.0)
        .await
    {
        tracing::warn!(
            error = %err,
            campaign_id = %campaign_id.0,
            window_id = %window_id.0,
            "record_window_prompt_message: set_window_scoreboard_message failed"
        );
    }
}

/// Shared group buttons use `UserId(0)` so any group member can click them.
const SHARED_BUTTON_USER: UserId = UserId(0);

const fn condition_label_ru(cond: Condition) -> &'static str {
    match cond {
        Condition::Blinded => "ослеплен",
        Condition::Charmed => "очарован",
        Condition::Deafened => "не слышит",
        Condition::Exhaustion => "истощение",
        Condition::Frightened => "испуган",
        Condition::Grappled => "схвачен",
        Condition::Incapacitated => "выведен из строя",
        Condition::Invisible => "невидим",
        Condition::Paralyzed => "парализован",
        Condition::Petrified => "окаменел",
        Condition::Poisoned => "отравлен",
        Condition::Prone => "сбит с ног",
        Condition::Restrained => "опутан",
        Condition::Stunned => "ошеломлен",
        Condition::Unconscious => "без сознания",
    }
}

fn archetype_label_ru(raw: Option<&str>) -> Option<&'static str> {
    match raw?.trim().to_ascii_lowercase().as_str() {
        "fighter" => Some("Воин"),
        "rogue" => Some("Плут"),
        "cleric" => Some("Жрец"),
        "wizard" => Some("Маг"),
        _ => None,
    }
}

fn parse_join_archetype(raw: &str) -> Option<PregenArchetype> {
    match raw.trim().to_lowercase().as_str() {
        "воин" | "боец" | "fighter" => Some(PregenArchetype::Fighter),
        "плут" | "вор" | "разбойник" | "rogue" => Some(PregenArchetype::Rogue),
        "жрец" | "клирик" | "целитель" | "cleric" => {
            Some(PregenArchetype::Cleric)
        }
        "маг" | "волшебник" | "wizard" => Some(PregenArchetype::Wizard),
        _ => None,
    }
}

fn format_hero_card(sheet: &CharacterSheet) -> String {
    let inv = if sheet.inventory.is_empty() {
        "пусто".to_owned()
    } else {
        sheet
            .inventory
            .iter()
            .map(|item| {
                let mut part = if item.quantity > 1 {
                    format!("{} x{}", escape_html(&item.name), item.quantity)
                } else {
                    escape_html(&item.name)
                };
                if item.is_key {
                    part.push_str(" [ключ]");
                }
                if item.status == ItemStatus::Used {
                    part.push_str(" [использован]");
                } else if item.status == ItemStatus::Lost {
                    part.push_str(" [утерян]");
                }
                if let Some(notes) = item
                    .notes
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    part.push_str(" (");
                    part.push_str(&escape_html(notes));
                    part.push(')');
                }
                part
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut status_tags: Vec<String> = Vec::new();
    if sheet.is_unconscious() {
        status_tags.push("без сознания".to_owned());
    }
    let exh = sheet.effective_exhaustion();
    if exh > 0 {
        status_tags.push(format!("истощение {exh}"));
    }
    for cond in &sheet.conditions {
        if matches!(cond, Condition::Unconscious | Condition::Exhaustion) {
            continue;
        }
        status_tags.push(condition_label_ru(*cond).to_owned());
    }
    let class_part = archetype_label_ru(sheet.archetype.as_deref())
        .map(|cls| format!("{cls}, "))
        .unwrap_or_default();
    let status_line = if status_tags.is_empty() {
        String::new()
    } else {
        format!("\nСостояния: {}", status_tags.join(", "))
    };
    let m = |ab: Ability| format!("{:+}", sheet.abilities.modifier(ab));
    let extra = crate::v012::render_v012_hero_extra(sheet);
    let extra_block = if extra.is_empty() {
        String::new()
    } else {
        format!("\n{}", extra.trim_end())
    };
    format!(
        "<b>Герой: {}</b> ({class_part}ур. {})\nHP {}/{} | AC {}{status_line}{extra_block}\nСИЛ {} · ЛОВ {} · ТЕЛ {} · ИНТ {} · МДР {} · ХАР {}\nСнаряжение: {}",
        escape_html(&sheet.name),
        sheet.level,
        sheet.hp_current,
        sheet.hp_max,
        sheet.ac,
        m(Ability::Str),
        m(Ability::Dex),
        m(Ability::Con),
        m(Ability::Int),
        m(Ability::Wis),
        m(Ability::Cha),
        inv,
    )
}

async fn build_join_keyboard(
    ctx: &BotContext,
    campaign_id: &dnd_domain::CampaignId,
    expires_at_ms: u64,
) -> Result<InlineKeyboardMarkup, dnd_storage::StorageError> {
    let scenario = ctx
        .coordinator
        .scenario_for_campaign(campaign_id)
        .await
        .ok();
    let mut rows = Vec::new();
    for pair in [
        [
            ("join_fighter", "fighter", "Воин"),
            ("join_rogue", "rogue", "Плут"),
        ],
        [
            ("join_cleric", "cleric", "Жрец"),
            ("join_wizard", "wizard", "Маг"),
        ],
    ] {
        let mut row = Vec::new();
        for (action, arch_id, base_label) in pair {
            let label = scenario
                .as_ref()
                .and_then(|s| {
                    s.pregens
                        .iter()
                        .find(|p| p.archetype.eq_ignore_ascii_case(arch_id))
                })
                .map_or_else(
                    || base_label.to_owned(),
                    |p| format!("{base_label} · {}", p.name),
                );
            let token = short_token();
            ctx.coordinator
                .storage
                .put_ui_callback(&UiCallback {
                    token: token.clone(),
                    campaign_id: campaign_id.clone(),
                    user_id: SHARED_BUTTON_USER,
                    action_kind: action.to_string(),
                    payload: json!({}),
                    expires_at_ms,
                })
                .await?;
            row.push(InlineKeyboardButton::callback(
                label,
                format!("{CB_PREFIX_JOIN}{token}"),
            ));
        }
        rows.push(row);
    }
    Ok(InlineKeyboardMarkup::new(rows))
}

const GENERATION_PROGRESS_QUIPS: &[&str] = &[
    "Мастер тасует колоду случайных встреч и прячет ловушки...",
    "Начищаю d20 до блеска и подкручиваю скрипящие двери в подземелье...",
    "Договариваюсь с трактирщиком, чтобы не выдал весь сюжет на первом ходу...",
    "Раскладываю улики так, чтобы вы точно нашли хотя бы половину...",
    "Рисую тайные ходы и раздаю персонажам подозрительные приметы...",
    "Завожу отсчет до беды и проверяю, чтобы до финала точно можно было дойти...",
    "Подбираю погоду помрачнее и прячу засаду за поворотом...",
    "Почти готово: сверяю карту локаций и протираю ширму мастера...",
];

fn format_generation_progress(step: usize, offset: usize) -> String {
    let idx = (offset + step) % GENERATION_PROGRESS_QUIPS.len();
    format!(
        "<b>Генерирую новое приключение...</b>\n<i>{}</i>",
        GENERATION_PROGRESS_QUIPS[idx]
    )
}

struct GenerationProgress {
    handle: tokio::task::JoinHandle<()>,
    _typing: TypingGuard,
    bot: TgBot,
    metrics: Arc<Metrics>,
    chat: ChatId,
    msg_id: MessageId,
}

impl GenerationProgress {
    async fn start(
        bot: &TgBot,
        metrics: Arc<Metrics>,
        target: ChatTarget,
        seed: u64,
    ) -> Option<Self> {
        let offset = usize::try_from(seed % (GENERATION_PROGRESS_QUIPS.len() as u64)).unwrap_or(0);
        let initial = format_generation_progress(0, offset);
        let sent = send_text_html(bot, &metrics, target, &initial, None)
            .await
            .ok()?;
        let typing = TypingGuard::start(bot, target, metrics.clone());
        let bg_bot = bot.clone();
        let bg_metrics = metrics.clone();
        let chat = target.chat_id;
        let msg_id = sent.id;
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(9));
            interval.tick().await;
            for step in 1..=10 {
                interval.tick().await;
                let text = format_generation_progress(step, offset);
                let _ = observe_tg(
                    &bg_metrics,
                    "editMessageText",
                    bg_bot
                        .edit_message_text(chat, msg_id, text)
                        .parse_mode(ParseMode::Html)
                        .send(),
                )
                .await;
            }
        });
        Some(Self {
            handle,
            _typing: typing,
            bot: bot.clone(),
            metrics,
            chat,
            msg_id,
        })
    }

    async fn finish(self, ctx: &BotContext) {
        self.handle.abort();
        if observe_tg(
            &self.metrics,
            "deleteMessage",
            self.bot.delete_message(self.chat, self.msg_id).send(),
        )
        .await
        .is_err()
        {
            schedule_service_cleanup(&self.bot, ctx, self.chat, self.msg_id).await;
        }
    }
}

impl Drop for GenerationProgress {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn sanitize_oneshot_arg(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

fn parse_oneshot_mode(raw: &str) -> OneshotMode<'_> {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    if matches!(lower.as_str(), "starter" | "старт" | "стартовый") {
        OneshotMode::Starter
    } else if trimmed.is_empty() {
        OneshotMode::Generated { theme: None }
    } else {
        OneshotMode::Generated {
            theme: Some(trimmed),
        }
    }
}

fn callback_expiry_for_window(window: &ActionWindow, now: u64) -> u64 {
    window
        .deadline_ms
        .saturating_add(CALLBACK_GRACE_MS)
        .max(now.saturating_add(CALLBACK_TTL_MS))
}

async fn is_short_delivery_active(ctx: &BotContext, chat_id: i64) -> bool {
    ctx.short_delivery_enabled
        && ctx
            .coordinator
            .storage
            .get_chat_settings(chat_id)
            .await
            .map_or(true, |s| s.short_delivery_enabled)
}

async fn send_started_oneshot(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    campaign: &Campaign,
    window: &ActionWindow,
    is_private: bool,
    now: u64,
) -> ResponseResult<()> {
    let expires_at = callback_expiry_for_window(window, now);
    let keyboard = match build_join_keyboard(ctx, &campaign.id, expires_at).await {
        Ok(keyboard) => keyboard,
        Err(err) => return report_error_with_ctx(bot, target, ctx, err).await,
    };
    if is_short_delivery_active(ctx, target.chat_id.0).await {
        let player_intro = ctx
            .coordinator
            .scene_intro_for_campaign(&campaign.id, &window.scene_id)
            .await
            .map(|(_, intro)| intro)
            .unwrap_or_default();
        let post = crate::short_post::render_short_start(
            &campaign.name,
            &player_intro,
            window.deadline_ms,
            is_private,
        );
        let detail = format!(
            "kind={} prose_words={} visible_chars={} has_journal={}",
            post.kind.as_str(),
            post.prose_words,
            post.visible_chars,
            post.journal_html.is_some()
        );
        dnd_telemetry::log_biz_event(
            "short_post_rendered",
            target.chat_id.0,
            None,
            Some(&campaign.id.0),
            &detail,
        );
        let sent =
            send_text_html(bot, &ctx.metrics, target, &post.main_html, Some(keyboard)).await?;
        record_window_prompt_message(&ctx.coordinator.storage, &campaign.id, &window.id, sent.id)
            .await;
        return Ok(());
    }
    let mut blocks = vec![format!(
        "<b>Приключение «{}» началось.</b>",
        escape_html(&campaign.name)
    )];
    if let Some((title, seed)) = ctx
        .coordinator
        .scene_intro_for_campaign(&campaign.id, &window.scene_id)
        .await
    {
        blocks.push(format!("\n<b>Сцена: {}</b>", escape_html(&title)));
        blocks.extend(render_dm_html_chunks(&seed, TELEGRAM_MAX_UTF16 - 128));
        blocks.push("\n<b>Что делаете?</b>".to_owned());
    }
    if let Ok(chars) = ctx.coordinator.storage.list_characters(&campaign.id).await
        && let Some(owner_hero) = chars.iter().find(|c| c.owner == campaign.owner)
    {
        blocks.push(format!("\n{}", format_hero_card(owner_hero)));
    }
    let hint = if is_private {
        "\nПросто напишите действие вашего героя в чат.\nСменить класс до первого хода можно кнопками ниже (или командой /join)."
    } else {
        "\nОтветьте реплаем на это сообщение, чтобы записать действие.\nСменить класс до первого хода или присоединиться можно кнопками ниже (или командой /join)."
    };
    blocks.push(hint.to_owned());
    let names = load_player_names(ctx, &campaign.id).await;
    blocks.push(format!("\n{}", format_scoreboard(window, &names)));

    let chunks = pack_html_blocks(&blocks, TELEGRAM_MAX_UTF16);
    let sent_ids =
        send_html_chunks(bot, &ctx.metrics, target, &chunks, Some(keyboard), None).await?;
    if let Some(&first_id) = sent_ids.first() {
        record_window_prompt_message(&ctx.coordinator.storage, &campaign.id, &window.id, first_id)
            .await;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn send_active_oneshot(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    campaign: &Campaign,
    window: &ActionWindow,
    user: UserId,
    requested_arg: &str,
    now: u64,
) -> ResponseResult<()> {
    let mut text = format!(
        "<b>Уже идет партия «{}».</b>\n",
        escape_html(&campaign.name)
    );
    if campaign.telegram_thread_id == target.thread_id_i32() {
        let _ = writeln!(
            text,
            "Сейчас открыт текущий ход ({}).",
            kind_label(window.kind)
        );
        text.push_str(
            "Чтобы продолжить, ответьте на последнее сообщение мастера. Состояние хода: /status.\n",
        );
    } else {
        text.push_str("Чтобы продолжить, вернитесь в топик, в котором идет игра.\n");
    }
    if window.status == WindowStatus::Closing {
        text.push_str("Мастер подводит итог текущего хода.");
    } else {
        let _ = writeln!(
            text,
            "Срок текущего хода: до {}.",
            fmt_msk(window.deadline_ms)
        );
    }

    let keyboard = if window.status == WindowStatus::Open
        && campaign.role_of(user).is_some_and(CampaignRole::is_dm)
    {
        let token = short_token();
        let confirmation = UiCallback {
            token: token.clone(),
            campaign_id: campaign.id.clone(),
            user_id: user,
            action_kind: "replace_oneshot".into(),
            payload: json!({
                "window_id": window.id.0,
                "thread_id": target.thread_id_i32(),
                "arg": sanitize_oneshot_arg(requested_arg),
            }),
            expires_at_ms: now + ONESHOT_CONFIRM_TTL_MS,
        };
        if let Err(err) = ctx.coordinator.storage.put_ui_callback(&confirmation).await {
            return report_error_with_ctx(bot, target, ctx, err).await;
        }
        text.push_str("\nНачать новую партию? Текущий ход закроется, история сохранится.");
        Some(InlineKeyboardMarkup::new(vec![vec![
            InlineKeyboardButton::callback(
                "Начать новую партию",
                format!("{CB_PREFIX_RESTART_OK}{token}"),
            ),
            InlineKeyboardButton::callback(
                "Оставить текущую",
                format!("{CB_PREFIX_RESTART_CANCEL}{token}"),
            ),
        ]]))
    } else {
        None
    };
    send_text_html(bot, &ctx.metrics, target, &text, keyboard).await?;
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn send_resolution_parts(
    bot: &TgBot,
    mut target: ChatTarget,
    ctx: &BotContext,
    delivery_id: Option<&str>,
    res: &WindowResolution,
    start_part: u32,
) -> ResponseResult<()> {
    let is_private = target.chat_id.0 > 0;
    let storage = &ctx.coordinator.storage;
    let is_legacy_inflight = start_part > 0
        && res.turn_record_id.is_none()
        && !res.is_campaign_finished
        && res.next_window.is_some();
    if !is_legacy_inflight && is_short_delivery_active(ctx, target.chat_id.0).await {
        return Box::pin(send_short_resolution_parts(
            bot,
            target,
            ctx,
            delivery_id,
            res,
            start_part,
            is_private,
        ))
        .await;
    }
    let chunks = format_resolution_chunks(res, is_private);
    let mut recorded_prompt = false;

    for (idx, chunk) in chunks.iter().enumerate() {
        let part_idx = u32::try_from(idx).unwrap_or(u32::MAX);
        if part_idx < start_part {
            continue;
        }
        if chunk.trim().is_empty() {
            if let Some(id) = delivery_id {
                let _ = storage.mark_delivery_progress(id, part_idx + 1).await;
            }
            continue;
        }
        let sent = match send_text_html(bot, &ctx.metrics, target, chunk, None).await {
            Ok(msg) => msg,
            Err(teloxide::RequestError::MigrateToChatId(new_id)) => {
                let _ = storage.migrate_chat(target.chat_id.0, new_id.0).await;
                target.chat_id = new_id;
                send_text_html(bot, &ctx.metrics, target, chunk, None).await?
            }
            Err(err) => return Err(err),
        };
        if let Some(id) = delivery_id {
            let _ = storage.mark_delivery_progress(id, part_idx + 1).await;
        }
        if !recorded_prompt && let Some(next) = res.next_window.as_ref() {
            recorded_prompt = true;
            record_window_prompt_message(storage, &next.campaign_id, &next.id, sent.id).await;
        }
    }

    let vote_part_idx = u32::try_from(chunks.len()).unwrap_or(u32::MAX);
    if start_part <= vote_part_idx
        && let Some(next) = &res.next_window
        && let Some(vote) = &next.vote
    {
        let now = now_ms();
        let expires_at = callback_expiry_for_window(next, now);
        let mut rows = Vec::new();
        for option in &vote.options {
            let token = short_token();
            if storage
                .put_ui_callback(&UiCallback {
                    token: token.clone(),
                    campaign_id: next.campaign_id.clone(),
                    user_id: SHARED_BUTTON_USER,
                    action_kind: "vote".to_string(),
                    payload: json!({ "option_id": option.id, "window_id": next.id.0 }),
                    expires_at_ms: expires_at,
                })
                .await
                .is_ok()
            {
                rows.push(vec![InlineKeyboardButton::callback(
                    option.label.clone(),
                    format!("{CB_PREFIX_VOTE}{token}"),
                )]);
            }
        }
        if !vote.options.is_empty() && rows.is_empty() {
            return Err(teloxide::RequestError::Io(Arc::new(std::io::Error::other(
                "failed to persist vote ui_callbacks",
            ))));
        }
        if !rows.is_empty() {
            let prompt_html = format!(
                "<b>Голосование:</b> {}\n<i>Можно уточнить детали у мастера реплаем, а проголосовать кнопкой ниже.</i>",
                escape_html(&vote.prompt)
            );
            let kb = InlineKeyboardMarkup::new(rows);
            let mut migrated = false;
            let sent =
                match send_text_html(bot, &ctx.metrics, target, &prompt_html, Some(kb.clone()))
                    .await
                {
                    Ok(msg) => msg,
                    Err(teloxide::RequestError::MigrateToChatId(new_id)) => {
                        let _ = storage.migrate_chat(target.chat_id.0, new_id.0).await;
                        target.chat_id = new_id;
                        migrated = true;
                        send_text_html(bot, &ctx.metrics, target, &prompt_html, Some(kb)).await?
                    }
                    Err(err) => return Err(err),
                };
            if migrated || !recorded_prompt {
                record_window_prompt_message(storage, &next.campaign_id, &next.id, sent.id).await;
            }
            if let Some(id) = delivery_id {
                let _ = storage.mark_delivery_progress(id, vote_part_idx + 1).await;
            }
        }
    }
    if start_part <= vote_part_idx {
        if !res.delivered_secrets.is_empty() {
            crate::v012::send_secret_teasers(bot, &ctx.metrics, target, &res.delivered_secrets)
                .await;
        }
        if !res.leveled_up_users.is_empty()
            && let Ok(chars) = storage.list_characters(&res.campaign_id).await
        {
            for uid in &res.leveled_up_users {
                if let Some(sheet) = chars.iter().find(|c| c.owner == *uid) {
                    let html = format!(
                        "⬆️ <b>{}</b> может перейти на уровень {}! Выберите перк:",
                        escape_html(&sheet.name),
                        (sheet.level + 1).min(3)
                    );
                    let kb = crate::v012::level_perk_keyboard(sheet);
                    let _ = send_text_html(bot, &ctx.metrics, target, &html, Some(kb)).await;
                }
            }
        }
        if res.is_campaign_finished {
            crate::v012::restore_all_member_tags(bot, storage, target.chat_id.0).await;
        } else if let Ok(chars) = storage.list_characters(&res.campaign_id).await
            && chars.iter().any(CharacterSheet::is_unconscious)
            && let Some(kb) = crate::v012::party_support_keyboard(&chars)
        {
            let _ = send_text_html(
                bot,
                &ctx.metrics,
                target,
                "<i>Один из героев без сознания. Помогите союзнику кнопкой ниже.</i>",
                Some(kb),
            )
            .await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn send_short_resolution_parts(
    bot: &TgBot,
    mut target: ChatTarget,
    ctx: &BotContext,
    delivery_id: Option<&str>,
    res: &WindowResolution,
    start_part: u32,
    is_private: bool,
) -> ResponseResult<()> {
    let storage = &ctx.coordinator.storage;
    let post = crate::short_post::render_short_resolution(res, is_private);
    let detail = format!(
        "kind={} prose_words={} visible_chars={} has_journal={}",
        post.kind.as_str(),
        post.prose_words,
        post.visible_chars,
        post.journal_html.is_some()
    );
    dnd_telemetry::log_biz_event(
        "short_post_rendered",
        target.chat_id.0,
        None,
        Some(&res.campaign_id.0),
        &detail,
    );

    let mut main_sent_id: Option<MessageId> = None;
    if start_part == 0 {
        let mut rows = Vec::new();
        if !res.is_campaign_finished
            && let Some(next) = &res.next_window
            && let Some(vote) = &next.vote
        {
            let expires_at = callback_expiry_for_window(next, now_ms());
            for option in &vote.options {
                let token = short_token();
                if storage
                    .put_ui_callback(&UiCallback {
                        token: token.clone(),
                        campaign_id: next.campaign_id.clone(),
                        user_id: SHARED_BUTTON_USER,
                        action_kind: "vote".to_string(),
                        payload: json!({ "option_id": option.id, "window_id": next.id.0 }),
                        expires_at_ms: expires_at,
                    })
                    .await
                    .is_ok()
                {
                    rows.push(vec![InlineKeyboardButton::callback(
                        option.label.clone(),
                        format!("{CB_PREFIX_VOTE}{token}"),
                    )]);
                }
            }
            if !vote.options.is_empty() && rows.is_empty() {
                return Err(teloxide::RequestError::Io(Arc::new(std::io::Error::other(
                    "failed to persist vote ui_callbacks",
                ))));
            }
        }
        if let Some(rec_id) = res.turn_record_id.as_deref() {
            rows.push(vec![crate::short_post::details_button(rec_id)]);
        }
        let kb = (!rows.is_empty()).then_some(InlineKeyboardMarkup::new(rows));
        let sent =
            match send_text_html(bot, &ctx.metrics, target, &post.main_html, kb.clone()).await {
                Ok(msg) => msg,
                Err(teloxide::RequestError::MigrateToChatId(new_id)) => {
                    let _ = storage.migrate_chat(target.chat_id.0, new_id.0).await;
                    target.chat_id = new_id;
                    send_text_html(bot, &ctx.metrics, target, &post.main_html, kb).await?
                }
                Err(err) => return Err(err),
            };
        main_sent_id = Some(sent.id);
        if let Some(id) = delivery_id
            && let Err(err) = storage.mark_delivery_progress(id, 1).await
        {
            tracing::warn!(delivery_id = id, error = %err, "mark_delivery_progress(1) failed");
        }
        if let Some(next) = res.next_window.as_ref() {
            record_window_prompt_message(storage, &next.campaign_id, &next.id, sent.id).await;
        }
    }

    if let Some(journal_html) = post.journal_html.as_deref()
        && start_part <= 1
    {
        let sent =
            match send_text_html_reply(bot, &ctx.metrics, target, journal_html, None, main_sent_id)
                .await
            {
                Ok(msg) => msg,
                Err(teloxide::RequestError::MigrateToChatId(new_id)) => {
                    let _ = storage.migrate_chat(target.chat_id.0, new_id.0).await;
                    target.chat_id = new_id;
                    send_text_html(bot, &ctx.metrics, target, journal_html, None).await?
                }
                Err(err) => return Err(err),
            };
        if let Some(id) = delivery_id
            && let Err(err) = storage.mark_delivery_progress(id, 2).await
        {
            tracing::warn!(delivery_id = id, error = %err, "mark_delivery_progress(2) failed");
        }
        if main_sent_id.is_none()
            && let Some(next) = res.next_window.as_ref()
        {
            record_window_prompt_message(storage, &next.campaign_id, &next.id, sent.id).await;
        }
    }

    let side_effect_boundary = if post.journal_html.is_some() { 2 } else { 1 };
    if start_part <= side_effect_boundary {
        send_resolution_followups(bot, target, ctx, res).await;
        if let Some(id) = delivery_id
            && let Err(err) = storage
                .mark_delivery_progress(id, side_effect_boundary + 1)
                .await
        {
            tracing::warn!(delivery_id = id, error = %err, "mark_delivery_progress(followups) failed");
        }
    }
    Ok(())
}

async fn send_resolution_followups(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    res: &WindowResolution,
) {
    let storage = &ctx.coordinator.storage;
    if !res.delivered_secrets.is_empty() {
        crate::v012::send_secret_teasers(bot, &ctx.metrics, target, &res.delivered_secrets).await;
    }
    if !res.leveled_up_users.is_empty()
        && let Ok(chars) = storage.list_characters(&res.campaign_id).await
    {
        for uid in &res.leveled_up_users {
            if let Some(sheet) = chars.iter().find(|c| c.owner == *uid) {
                let html = format!(
                    "⬆️ <b>{}</b> может перейти на уровень {}. Выберите перк кнопками ниже.",
                    escape_html(&sheet.name),
                    (sheet.level + 1).min(3)
                );
                let kb = crate::v012::level_perk_keyboard(sheet);
                let _ = send_text_html(bot, &ctx.metrics, target, &html, Some(kb)).await;
            }
        }
    }
    if res.is_campaign_finished {
        crate::v012::restore_all_member_tags(bot, storage, target.chat_id.0).await;
    } else if let Ok(chars) = storage.list_characters(&res.campaign_id).await
        && chars.iter().any(CharacterSheet::is_unconscious)
        && let Some(kb) = crate::v012::party_support_keyboard(&chars)
    {
        let _ = send_text_html(
            bot,
            &ctx.metrics,
            target,
            "<i>Один из героев без сознания. Помогите союзнику кнопкой ниже.</i>",
            Some(kb),
        )
        .await;
    }
}

/// Spawn slow LLM window resolution off the per-chat `Dispatcher` queue so the chat stays responsive.
fn spawn_window_resolution(
    bot: TgBot,
    target: ChatTarget,
    ctx: Arc<BotContext>,
    campaign_id: CampaignId,
    window_id: WindowId,
    vote_msg_to_clear: Option<MessageId>,
    close_detail: &'static str,
) {
    let span = tracing::info_span!(
        "turn.resolve",
        chat_id = redact_chat_id_for_log(target.chat_id.0),
        campaign_id = %campaign_id.0,
        window_id = %window_id.0,
    );
    let tasks_ctx = ctx.clone();
    tasks_ctx.tasks.spawn(
        async move {
            let lock = ctx.campaign_resolve_lock(&campaign_id).await;
            let _guard = lock.lock().await;
            let _typing = TypingGuard::start(&bot, target, ctx.metrics.clone());
            let t_res = Instant::now();
            match ctx
                .coordinator
                .close_and_resolve_window_for(&campaign_id, &window_id, now_ms())
                .await
            {
                Ok(res) => {
                    ctx.metrics
                        .record_turn_resolution(t_res.elapsed().as_secs_f64());
                    ctx.metrics.record_window_closed(WindowCloseLabel::Early);
                    if let Some(msg_id) = vote_msg_to_clear {
                        clear_inline_buttons(&bot, &ctx.metrics, target.chat_id, msg_id).await;
                    }
                    log_biz_event(
                        "window_closed_early",
                        target.chat_id.0,
                        None,
                        Some(&campaign_id.0),
                        close_detail,
                    );
                    deliver_resolution_with_outbox(&bot, target, &ctx, &res).await;
                }
                Err(EngineError::OneshotResolving | EngineError::NoOpenWindow) => {}
                Err(err) => {
                    let _ = report_error_with_ctx(&bot, target, &ctx, err).await;
                }
            }
        }
        .instrument(span),
    );
}

struct CommandOutcomeGuard {
    metrics: Arc<Metrics>,
    label: CommandLabel,
    outcome: OutcomeLabel,
}

impl CommandOutcomeGuard {
    fn new(metrics: Arc<Metrics>, label: CommandLabel) -> Self {
        Self {
            metrics,
            label,
            outcome: OutcomeLabel::Error,
        }
    }

    fn mark_ok(&mut self) {
        self.outcome = OutcomeLabel::Ok;
    }
}

impl Drop for CommandOutcomeGuard {
    fn drop(&mut self) {
        self.metrics
            .record_command(self.label.clone(), self.outcome.clone());
    }
}

async fn reject_anonymous_player(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
) -> ResponseResult<()> {
    let sent = send_plain(
        bot,
        &ctx.metrics,
        target,
        "Вы пишете от имени группы или канала. Чтобы играть за героя и нажимать кнопки, пишите от своего личного аккаунта.",
    )
    .await?;
    schedule_error_cleanup(bot, ctx, target.chat_id, sent.id).await;
    Ok(())
}

pub fn handle_command(
    bot: TgBot,
    msg: Message,
    cmd: Command,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_command_inner(bot, msg, cmd, ctx))
}

struct CmdEnv<'a> {
    bot: &'a TgBot,
    msg: &'a Message,
    ctx: &'a Arc<BotContext>,
    storage: &'a Arc<dyn Storage>,
    target: ChatTarget,
    chat: ChatId,
    chat_id: i64,
    user: UserId,
    from_id: teloxide::types::UserId,
    is_private: bool,
    is_non_personal: bool,
}

#[allow(clippy::too_many_lines)]
async fn cmd_info_and_settings(
    env: &CmdEnv<'_>,
    cmd: Command,
    cmd_guard: &mut CommandOutcomeGuard,
) -> ResponseResult<()> {
    let bot = env.bot;
    let ctx = env.ctx;
    let storage = env.storage;
    let target = env.target;
    let chat = env.chat;
    let chat_id = env.chat_id;
    let user = env.user;
    let is_private = env.is_private;
    match cmd {
        Command::Start(payload) => {
            if is_private && let Some(secret_id) = payload.trim().strip_prefix("secret_") {
                if let Ok(Some(secret)) = storage.get_party_secret(secret_id).await {
                    if secret.recipient_user_id == user {
                        let html = format!(
                            "🔒 <b>Личная тайна: {}</b>\n\n{}",
                            escape_html(&secret.title),
                            escape_html(&secret.body)
                        );
                        send_text_html(bot, &ctx.metrics, target, &html, None).await?;
                    } else {
                        send_plain(
                            bot,
                            &ctx.metrics,
                            target,
                            "Эта тайна предназначена другому герою.",
                        )
                        .await?;
                    }
                } else {
                    send_plain(bot, &ctx.metrics, target, "Эта тайна больше не найдена.").await?;
                }
                cmd_guard.mark_ok();
                return Ok(());
            }
            if is_private && let Some(rec_id) = payload.trim().strip_prefix("turn_") {
                if let Ok(Some(record)) = storage.get_turn_record(rec_id).await
                    && let Ok(Some(campaign)) = storage.get_campaign(&record.campaign_id).await
                    && (campaign.telegram_chat_id == user.0 || campaign.members.contains_key(&user))
                {
                    let pages = crate::short_post::render_turn_details_pages(&record);
                    let kb =
                        crate::short_post::details_pagination_keyboard(&record.id, 0, pages.len());
                    send_text_html(bot, &ctx.metrics, target, &pages[0], kb).await?;
                } else {
                    send_plain(bot, &ctx.metrics, target, "Запись этого хода недоступна.").await?;
                }
                cmd_guard.mark_ok();
                return Ok(());
            }
            let welcome = if is_private {
                WELCOME_PRIVATE
            } else {
                WELCOME_GROUP
            };
            send_text_html(
                bot,
                &ctx.metrics,
                target,
                welcome,
                Some(welcome_keyboard(ctx.donate_url.as_deref())),
            )
            .await?;
            cmd_guard.mark_ok();
        }
        Command::Help | Command::Rules => {
            let sent = send_text_html(
                bot,
                &ctx.metrics,
                target,
                &rules_guide_html(ctx.donate_url.as_deref()),
                None,
            )
            .await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
        }
        Command::Changelog => {
            for msg_id in
                send_html_chunked(bot, &ctx.metrics, target, &format_recent_changelog(2)).await?
            {
                schedule_service_cleanup(bot, ctx, chat, msg_id).await;
            }
            cmd_guard.mark_ok();
        }
        Command::ChangelogStatus => {
            let settings =
                try_or_report!(storage.get_chat_settings(chat_id).await, bot, target, ctx);
            let state = if settings.changelog_enabled {
                "включены"
            } else {
                "выключены"
            };
            let last = settings
                .last_announced_version
                .as_deref()
                .map_or_else(|| "пока не отправлялись".to_owned(), |v| format!("v{v}"));
            let text = format!(
                "<b>Анонсы обновлений Ironscribe</b>\nСтатус в этом чате: <b>{state}</b>\nПоследняя объявленная версия: {last}\nТекущая версия бота: v{CURRENT_VERSION}\n\nПереключить: /changelog_post"
            );
            let sent = send_text_html(bot, &ctx.metrics, target, &text, None).await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
        }
        Command::ChangelogPost => {
            if !is_chat_admin(bot, &ctx.metrics, env.msg, env.from_id).await {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Менять настройку анонсов может только администратор чата.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let settings =
                try_or_report!(storage.get_chat_settings(chat_id).await, bot, target, ctx);
            let next = !settings.changelog_enabled;
            try_or_report!(
                storage.set_chat_changelog_enabled(chat_id, next).await,
                bot,
                target,
                ctx
            );
            if next {
                let _ = storage
                    .set_chat_changelog_thread(chat_id, target.thread_id_i32())
                    .await;
            }
            let reply = if next {
                "Анонсы обновлений Ironscribe в этом чате включены."
            } else {
                "Анонсы обновлений Ironscribe в этом чате выключены."
            };
            let sent = send_plain(bot, &ctx.metrics, target, reply).await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
        }
        Command::Cleanup(arg) => {
            let trimmed = arg.trim();
            if trimmed.is_empty() {
                let settings =
                    try_or_report!(storage.get_chat_settings(chat_id).await, bot, target, ctx);
                let text = format!(
                    "<b>Автоуборка служебных сообщений:</b> {}\n\nСцены мастера, итоги ходов, карты и сообщения игроков бот никогда не удаляет. Убираются только справка, ошибки и технические подтверждения.\n\nНастроить: <code>/cleanup 300</code> (от 10 до 3600 с) или <code>/cleanup off</code>.",
                    format_cleanup_duration(settings.auto_cleanup_secs),
                );
                let sent = send_text_html(bot, &ctx.metrics, target, &text, None).await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            if !is_chat_admin(bot, &ctx.metrics, env.msg, env.from_id).await {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Менять автоуборку может только администратор чата.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let Some(secs) = parse_cleanup_arg(trimmed) else {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Укажите число от 10 до 3600 секунд (например, /cleanup 300) или /cleanup off.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            };
            try_or_report!(
                storage.set_chat_cleanup_secs(chat_id, secs).await,
                bot,
                target,
                ctx
            );
            let sent = send_plain(
                bot,
                &ctx.metrics,
                target,
                &format!(
                    "Автоуборка служебных сообщений: {}.",
                    format_cleanup_duration(secs)
                ),
            )
            .await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
        }
        Command::Brief(arg) => {
            let trimmed = arg.trim().to_lowercase();
            if trimmed.is_empty() {
                let settings =
                    try_or_report!(storage.get_chat_settings(chat_id).await, bot, target, ctx);
                let active = ctx.short_delivery_enabled && settings.short_delivery_enabled;
                let state = if !ctx.short_delivery_enabled {
                    "отключена глобально"
                } else if active {
                    "включена"
                } else {
                    "выключена"
                };
                let text = format!(
                    "Короткая подача постов сейчас {state}. Переключить можно командой /brief on или /brief off."
                );
                let sent = send_plain(bot, &ctx.metrics, target, &text).await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            if !is_private && !is_chat_admin(bot, &ctx.metrics, env.msg, env.from_id).await {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Переключать короткую подачу в группе может только администратор чата.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let enabled = match trimmed.as_str() {
                "on" | "вкл" => true,
                "off" | "выкл" => false,
                _ => {
                    let sent = send_plain(
                        bot,
                        &ctx.metrics,
                        target,
                        "Укажите /brief on или /brief off.",
                    )
                    .await?;
                    schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                    cmd_guard.mark_ok();
                    return Ok(());
                }
            };
            try_or_report!(
                storage.set_chat_short_delivery(chat_id, enabled).await,
                bot,
                target,
                ctx
            );
            let reply = if enabled {
                "Короткая подача постов включена."
            } else {
                "Короткая подача постов выключена, вернется подробный формат."
            };
            let sent = send_plain(bot, &ctx.metrics, target, reply).await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn cmd_new_oneshot(
    env: &CmdEnv<'_>,
    raw_arg: String,
    cmd_guard: &mut CommandOutcomeGuard,
) -> ResponseResult<()> {
    let bot = env.bot;
    let ctx = env.ctx;
    let storage = env.storage;
    let target = env.target;
    let chat = env.chat;
    let chat_id = env.chat_id;
    let user = env.user;
    let is_private = env.is_private;
    if env.is_non_personal {
        reject_anonymous_player(bot, target, ctx).await?;
        cmd_guard.mark_ok();
        return Ok(());
    }
    if raw_arg.trim().is_empty() {
        if let Ok(Some(prev)) = storage.get_campaign_by_chat(chat_id).await
            && let Ok(Some(open_window)) = storage.get_open_window(&prev.id).await
        {
            send_active_oneshot(
                bot,
                target,
                ctx,
                &prev,
                &open_window,
                user,
                &raw_arg,
                now_ms(),
            )
            .await?;
        } else {
            send_text_html(
                bot,
                &ctx.metrics,
                target,
                "<b>Выберите формат приключения:</b>\n• <b>Вылазка</b>: 1 акт, быстрая игра на час.\n• <b>Вечер</b>: 2 акта, прокачка до 2 уровня.\n• <b>Сага</b>: 3 акта, боссы и прокачка до 3 уровня.\n\n<i>Или сразу с темой: /new_oneshot детектив на дирижабле\nГотовый стартовый ваншот без генерации: /new_oneshot старт</i>",
                Some(crate::v012::adventure_format_keyboard("")),
            )
            .await?;
        }
        cmd_guard.mark_ok();
        return Ok(());
    }
    let now = now_ms();
    let mode_preview = parse_oneshot_mode(&raw_arg);
    if let Ok(Some(prev)) = storage.get_campaign_by_chat(chat_id).await
        && let Ok(Some(open_window)) = storage.get_open_window(&prev.id).await
    {
        send_active_oneshot(bot, target, ctx, &prev, &open_window, user, &raw_arg, now).await?;
        cmd_guard.mark_ok();
        return Ok(());
    }
    if matches!(mode_preview, OneshotMode::Generated { .. }) {
        let Some(gen_guard) = ctx.try_begin_generation(chat_id) else {
            let sent = send_plain(
                bot,
                &ctx.metrics,
                target,
                "Приключение уже генерируется для этого чата, подождите несколько секунд.",
            )
            .await?;
            schedule_error_cleanup(bot, ctx, chat, sent.id).await;
            cmd_guard.mark_ok();
            return Ok(());
        };
        // Spawn heavy LLM scenario generation off the per-chat dispatcher queue.
        let bg_bot = bot.clone();
        let bg_ctx = ctx.clone();
        let span = tracing::info_span!(
            "oneshot.generate",
            chat_id = redact_chat_id_for_log(chat_id),
        );
        ctx.tasks.spawn(
            async move {
                let _gen_guard = gen_guard;
                let progress =
                    GenerationProgress::start(&bg_bot, bg_ctx.metrics.clone(), target, now).await;
                let mode = parse_oneshot_mode(&raw_arg);
                let result = Box::pin(bg_ctx.coordinator.start_oneshot_with_mode(
                    chat_id,
                    target.thread_id_i32(),
                    user,
                    WindowPreset::Standard12h,
                    mode,
                    now_ms(),
                ))
                .await;
                if let Some(p) = progress {
                    p.finish(&bg_ctx).await;
                }
                match result {
                    Ok((campaign, window)) => {
                        if let Err(err) = send_started_oneshot(
                            &bg_bot,
                            target,
                            &bg_ctx,
                            &campaign,
                            &window,
                            is_private,
                            now_ms(),
                        )
                        .await
                        {
                            tracing::warn!(
                                chat_id = redact_chat_id_for_log(chat_id),
                                campaign_id = %campaign.id.0,
                                error = %err,
                                "send_started_oneshot failed; retrying once"
                            );
                            tokio::time::sleep(Duration::from_secs(2)).await;
                            if let Err(err2) = send_started_oneshot(
                                &bg_bot,
                                target,
                                &bg_ctx,
                                &campaign,
                                &window,
                                is_private,
                                now_ms(),
                            )
                            .await
                            {
                                tracing::error!(
                                    chat_id = redact_chat_id_for_log(chat_id),
                                    campaign_id = %campaign.id.0,
                                    error = %err2,
                                    "send_started_oneshot retry failed"
                                );
                            }
                        }
                    }
                    Err(EngineError::ActiveOneshot { campaign, window }) => {
                        let _ = send_active_oneshot(
                            &bg_bot,
                            target,
                            &bg_ctx,
                            &campaign,
                            &window,
                            user,
                            &raw_arg,
                            now_ms(),
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = report_error_with_ctx(&bg_bot, target, &bg_ctx, err).await;
                    }
                }
            }
            .instrument(span),
        );
        cmd_guard.mark_ok();
        return Ok(());
    }
    let result = Box::pin(ctx.coordinator.start_oneshot_with_mode(
        chat_id,
        target.thread_id_i32(),
        user,
        WindowPreset::Standard12h,
        mode_preview,
        now,
    ))
    .await;
    match result {
        Ok((campaign, window)) => {
            send_started_oneshot(bot, target, ctx, &campaign, &window, is_private, now).await?;
            cmd_guard.mark_ok();
        }
        Err(EngineError::ActiveOneshot { campaign, window }) => {
            send_active_oneshot(bot, target, ctx, &campaign, &window, user, &raw_arg, now).await?;
            cmd_guard.mark_ok();
        }
        Err(err) => {
            return report_error_with_ctx(bot, target, ctx, err).await;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn cmd_monetization_and_tags(
    env: &CmdEnv<'_>,
    cmd: Command,
    cmd_guard: &mut CommandOutcomeGuard,
) -> ResponseResult<()> {
    let bot = env.bot;
    let ctx = env.ctx;
    let storage = env.storage;
    let target = env.target;
    let chat = env.chat;
    let chat_id = env.chat_id;
    let user = env.user;
    let is_private = env.is_private;
    match cmd {
        Command::Donate => {
            let mut text = String::from("<b>Поддержать Ironscribe</b>\n\n");
            if let Some(url) = ctx.donate_url.as_deref() {
                let _ = writeln!(
                    text,
                    "Внешняя ссылка для поддержки: <a href=\"{0}\">{0}</a>\n",
                    escape_html(url)
                );
            }
            let kb = if ctx.monetization.stars_payments_enabled {
                text.push_str(
                    "Или поддержите проект и откройте длинные форматы за Telegram Stars (★):",
                );
                Some(crate::v012::stars_donate_keyboard())
            } else {
                if ctx.donate_url.is_none() {
                    text.push_str("Оплата через Telegram Stars сейчас выключена на этом сервере.");
                }
                None
            };
            send_text_html(bot, &ctx.metrics, target, &text, kb).await?;
            cmd_guard.mark_ok();
        }
        Command::PaySupport => {
            send_text_html(
                bot,
                &ctx.metrics,
                target,
                crate::v012::PAYSUPPORT_TEXT,
                None,
            )
            .await?;
            cmd_guard.mark_ok();
        }
        Command::Terms => {
            send_text_html(bot, &ctx.metrics, target, crate::v012::TERMS_TEXT, None).await?;
            cmd_guard.mark_ok();
        }
        Command::Byok(raw_args) => {
            Box::pin(crate::v012::handle_byok_command(
                bot,
                &ctx.metrics,
                storage,
                &ctx.monetization,
                env.msg,
                target,
                is_private,
                user.0,
                &raw_args,
                now_ms(),
            ))
            .await?;
            cmd_guard.mark_ok();
        }
        Command::Refund(raw_args) => {
            Box::pin(crate::v012::handle_refund_command(
                bot,
                &ctx.metrics,
                storage,
                target,
                chat_id,
                ctx.monetization.admin_owner_chat_id,
                &raw_args,
            ))
            .await?;
            cmd_guard.mark_ok();
        }
        Command::Tags(raw_arg) => {
            if is_private {
                send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Команда /tags работает только в групповых чатах.",
                )
                .await?;
                cmd_guard.mark_ok();
                return Ok(());
            }
            if !is_chat_admin(bot, &ctx.metrics, env.msg, env.from_id).await {
                send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Включать и выключать /tags могут только администраторы чата.",
                )
                .await?;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let arg = raw_arg.trim().to_ascii_lowercase();
            match arg.as_str() {
                "on" | "вкл" => {
                    use tg_raw::BotApi10Ext as _;
                    let can_manage = if let Some(bid) = ctx.bot_id() {
                        bot.get_chat_member_ext(chat, bid)
                            .await
                            .is_ok_and(|m| m.can_manage_tags())
                    } else {
                        false
                    };
                    if can_manage {
                        let _ = storage.set_chat_tags_enabled(chat.0, true).await;
                        if let Ok(Some(camp)) = storage.get_campaign_by_chat(chat.0).await
                            && let Ok(chars) = storage.list_characters(&camp.id).await
                        {
                            for ch in chars {
                                crate::v012::maybe_apply_role_tag(
                                    bot,
                                    storage,
                                    chat.0,
                                    ch.owner.0,
                                    ctx.bot_id(),
                                    ch.archetype.as_deref(),
                                    &ch.name,
                                    now_ms(),
                                )
                                .await;
                            }
                        }
                        send_plain(
                            bot,
                            &ctx.metrics,
                            target,
                            "Ролевые теги включены! После финала партии бот вернет прежние теги участников.",
                        )
                        .await?;
                    } else {
                        send_plain(
                            bot,
                            &ctx.metrics,
                            target,
                            "Чтобы бот ставил ролевые теги, выдайте ему право «Управление тегами участников» в настройках группы.",
                        )
                        .await?;
                    }
                }
                "off" | "выкл" => {
                    let _ = storage.set_chat_tags_enabled(chat.0, false).await;
                    crate::v012::restore_all_member_tags(bot, storage, chat.0).await;
                    send_plain(
                        bot,
                        &ctx.metrics,
                        target,
                        "Ролевые теги выключены, прежние теги восстановлены.",
                    )
                    .await?;
                }
                _ => {
                    send_plain(
                        bot,
                        &ctx.metrics,
                        target,
                        "Использование: /tags on или /tags off",
                    )
                    .await?;
                }
            }
            cmd_guard.mark_ok();
        }
        _ => {}
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn cmd_campaign_party(
    env: &CmdEnv<'_>,
    campaign: &Campaign,
    cmd: Command,
    cmd_guard: &mut CommandOutcomeGuard,
) -> ResponseResult<()> {
    let bot = env.bot;
    let ctx = env.ctx;
    let storage = env.storage;
    let target = env.target;
    let chat = env.chat;
    let user = env.user;
    let is_private = env.is_private;
    if env.is_non_personal {
        reject_anonymous_player(bot, target, ctx).await?;
        cmd_guard.mark_ok();
        return Ok(());
    }
    match cmd {
        Command::Join(raw_class) => {
            let trimmed = raw_class.trim();
            if trimmed.is_empty() {
                let open = storage.get_open_window(&campaign.id).await.ok().flatten();
                let expires_at = open.as_ref().map_or_else(
                    || now_ms().saturating_add(CALLBACK_TTL_MS),
                    |w| callback_expiry_for_window(w, now_ms()),
                );
                let keyboard = try_or_report!(
                    build_join_keyboard(ctx, &campaign.id, expires_at).await,
                    bot,
                    target,
                    ctx
                );
                let sent = send_text_html(
                    bot,
                    &ctx.metrics,
                    target,
                    "<b>Выберите класс героя</b> (или введите <code>/join воин</code>, <code>плут</code>, <code>жрец</code>, <code>маг</code>):",
                    Some(keyboard),
                )
                .await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let Some(archetype) = parse_join_archetype(trimmed) else {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Доступные классы: воин, плут, жрец, маг. Например: /join маг",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            };
            let sheet = try_or_report!(
                ctx.coordinator
                    .join_with_pregen(&campaign.id, user, archetype)
                    .await,
                bot,
                target,
                ctx
            );
            send_text_html(bot, &ctx.metrics, target, &format_hero_card(&sheet), None).await?;
        }
        Command::Hero => {
            let chars = try_or_report!(
                storage.list_characters(&campaign.id).await,
                bot,
                target,
                ctx
            );
            if let Some(sheet) = chars.into_iter().find(|c| c.owner == user) {
                let html = format_hero_card(&sheet);
                let kb = crate::v012::hero_card_keyboard(&sheet, !is_private);
                if is_private {
                    send_text_html(bot, &ctx.metrics, target, &html, Some(kb)).await?;
                } else if let Some(msg_id) = crate::v012::send_ephemeral_hero(
                    bot,
                    &ctx.metrics,
                    target,
                    env.from_id.0,
                    &html,
                    kb,
                )
                .await
                {
                    schedule_service_cleanup(bot, ctx, chat, msg_id).await;
                }
            } else {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "У вас еще нет героя в этой партии. Вступите командой /join или кнопкой под сценой.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
            }
        }
        Command::Rename(raw_name) => {
            if raw_name.trim().is_empty() {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Укажите новое имя героя: /rename Имя",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let sheet = try_or_report!(
                ctx.coordinator
                    .rename_character(&campaign.id, user, &raw_name)
                    .await,
                bot,
                target,
                ctx
            );
            send_text_html(bot, &ctx.metrics, target, &format_hero_card(&sheet), None).await?;
            crate::v012::maybe_apply_role_tag(
                bot,
                storage,
                chat.0,
                user.0,
                ctx.bot_id(),
                sheet.archetype.as_deref(),
                &sheet.name,
                now_ms(),
            )
            .await;
        }
        Command::Rest => {
            send_text_html(
                bot,
                &ctx.metrics,
                target,
                "<b>Привал отряда</b>\nВыберите отдых:\n• Короткий: половина HP и заряды способностей.\n• Долгий: полное HP, все ячейки заклинаний, но +1 к часам угрозы.",
                Some(crate::v012::rest_keyboard()),
            )
            .await?;
        }
        Command::Pause => {
            let ready_window = try_or_report!(
                ctx.coordinator.pause_player(&campaign.id, user).await,
                bot,
                target,
                ctx
            );
            let sent = send_plain(
                bot,
                &ctx.metrics,
                target,
                "Ваш герой на паузе. Вернуться с краткой сводкой: /resume.",
            )
            .await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            if let Some(ready_window_id) = ready_window {
                spawn_window_resolution(
                    bot.clone(),
                    target,
                    ctx.clone(),
                    campaign.id.clone(),
                    ready_window_id,
                    None,
                    "resolved_after_pause",
                );
            }
        }
        Command::Resume => {
            let catchup = try_or_report!(
                ctx.coordinator
                    .resume_player_catchup(&campaign.id, user)
                    .await,
                bot,
                target,
                ctx
            );
            send_markdown_chunked(bot, &ctx.metrics, target, &catchup, None).await?;
        }
        _ => {}
    }
    cmd_guard.mark_ok();
    Ok(())
}

#[allow(clippy::too_many_lines)]
async fn cmd_campaign_views(
    env: &CmdEnv<'_>,
    campaign: &Campaign,
    cmd: Command,
    cmd_guard: &mut CommandOutcomeGuard,
) -> ResponseResult<()> {
    let bot = env.bot;
    let ctx = env.ctx;
    let storage = env.storage;
    let target = env.target;
    let chat = env.chat;
    let user = env.user;
    match cmd {
        Command::Status => {
            if let Some(window) = try_or_report!(
                storage.get_open_window(&campaign.id).await,
                bot,
                target,
                ctx
            ) {
                let names = load_player_names(ctx, &campaign.id).await;
                for msg_id in send_html_chunked(
                    bot,
                    &ctx.metrics,
                    target,
                    &format_scoreboard(&window, &names),
                )
                .await?
                {
                    schedule_service_cleanup(bot, ctx, chat, msg_id).await;
                }
            } else {
                let sent =
                    send_plain(bot, &ctx.metrics, target, "Активного хода сейчас нет.").await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
            }
        }
        Command::Summary => {
            if let Some(summary) = try_or_report!(
                storage.get_latest_episode_summary(&campaign.id).await,
                bot,
                target,
                ctx
            ) {
                send_html_chunked(bot, &ctx.metrics, target, &format_summary(&summary)).await?;
            } else {
                let sent = send_plain(bot, &ctx.metrics, target, "Сводок пока нет.").await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
            }
        }
        Command::Map => {
            let scene_id = try_or_report!(
                storage.get_current_scene_id(&campaign.id).await,
                bot,
                target,
                ctx
            );
            let scenario = try_or_report!(
                ctx.coordinator.scenario_for_campaign(&campaign.id).await,
                bot,
                target,
                ctx
            );
            let map = match scene_map(&scenario, scene_id) {
                Ok(map) => map,
                Err(text) => {
                    let sent = send_plain(bot, &ctx.metrics, target, &text).await?;
                    schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                    cmd_guard.mark_ok();
                    return Ok(());
                }
            };
            ctx.metrics.record_map_render();
            let png = try_or_report!(dnd_map::render_png(&map), bot, target, ctx);
            let caption = format!(
                "<b>Карта: {}</b> ({}x{}, 1 клетка = 5 фт)",
                escape_html(&map.title),
                map.width,
                map.height
            );
            send_photo_html(
                bot,
                &ctx.metrics,
                target,
                png,
                "ironscribe-map.png",
                &caption,
            )
            .await?;
        }
        Command::Extend => {
            if env.is_non_personal {
                reject_anonymous_player(bot, target, ctx).await?;
                cmd_guard.mark_ok();
                return Ok(());
            }
            let now = now_ms();
            let window = try_or_report!(
                ctx.coordinator
                    .extend_window_deadline(&campaign.id, user, 6 * 3_600_000, now)
                    .await,
                bot,
                target,
                ctx
            );
            let names = load_player_names(ctx, &campaign.id).await;
            let text = format!(
                "Срок хода продлен на 6 часов.\n\n{}",
                format_scoreboard(&window, &names)
            );
            send_html_chunked(bot, &ctx.metrics, target, &text).await?;
        }
        Command::Export => {
            let chars = try_or_report!(
                storage.list_characters(&campaign.id).await,
                bot,
                target,
                ctx
            );
            let summary = try_or_report!(
                storage.get_latest_episode_summary(&campaign.id).await,
                bot,
                target,
                ctx
            );
            let events = storage
                .list_recent_events(&campaign.id, 500)
                .await
                .unwrap_or_default();
            let mut md = format!(
                "# {}\n\n- Ходов сыграно: {}\n\n## Герои\n",
                campaign.name, campaign.turn.0
            );
            for ch in &chars {
                let class_str = archetype_label_ru(ch.archetype.as_deref()).unwrap_or("Герой");
                let m = |ab: Ability| format!("{:+}", ch.abilities.modifier(ab));
                let _ = writeln!(
                    md,
                    "- **{}** ({class_str}, ур. {}, HP {}/{}, AC {}, СИЛ {}, ЛОВ {}, ТЕЛ {}, ИНТ {}, МДР {}, ХАР {})",
                    ch.name,
                    ch.level,
                    ch.hp_current,
                    ch.hp_max,
                    ch.ac,
                    m(Ability::Str),
                    m(Ability::Dex),
                    m(Ability::Con),
                    m(Ability::Int),
                    m(Ability::Wis),
                    m(Ability::Cha),
                );
                let mut status_tags: Vec<String> = Vec::new();
                if ch.is_unconscious() {
                    status_tags.push("без сознания".to_owned());
                }
                let exh = ch.effective_exhaustion();
                if exh > 0 {
                    status_tags.push(format!("истощение {exh}"));
                }
                for cond in &ch.conditions {
                    if matches!(cond, Condition::Unconscious | Condition::Exhaustion) {
                        continue;
                    }
                    status_tags.push(condition_label_ru(*cond).to_owned());
                }
                if !status_tags.is_empty() {
                    let _ = writeln!(md, "  - Состояния: {}", status_tags.join(", "));
                }
                if !ch.inventory.is_empty() {
                    let items: Vec<String> = ch
                        .inventory
                        .iter()
                        .map(|it| {
                            let mut part = if it.quantity > 1 {
                                format!("{} x{}", it.name, it.quantity)
                            } else {
                                it.name.clone()
                            };
                            if it.is_key {
                                part.push_str(" [ключ]");
                            }
                            if it.status == ItemStatus::Used {
                                part.push_str(" [использован]");
                            } else if it.status == ItemStatus::Lost {
                                part.push_str(" [утерян]");
                            }
                            if let Some(notes) =
                                it.notes.as_deref().map(str::trim).filter(|s| !s.is_empty())
                            {
                                part.push_str(" (");
                                part.push_str(notes);
                                part.push(')');
                            }
                            part
                        })
                        .collect();
                    let _ = writeln!(md, "  - Снаряжение: {}", items.join(", "));
                }
            }
            if let Some(s) = summary {
                let _ = writeln!(md, "\n## Сводка эпизода #{}", s.episode_number);
                for entry in &s.entries {
                    let label = if entry.resolved {
                        "Закрыто"
                    } else {
                        match entry.status {
                            EpistemicStatus::ObservedFact => "Факт",
                            EpistemicStatus::Hypothesis => "Предположение",
                            EpistemicStatus::OpenQuestion => "Открытый вопрос",
                        }
                    };
                    let _ = writeln!(md, "- [{label}] {}", entry.text);
                }
            }
            let narrations: Vec<String> = events
                .iter()
                .filter_map(|rec| match &rec.event {
                    GameEvent::DmNarrated {
                        turn,
                        scene_id,
                        text,
                        ..
                    } => Some(format!("### Ход {} ({scene_id})\n{text}\n", turn.0)),
                    GameEvent::ClockAdvanced {
                        clock_name,
                        new_value,
                        max_value,
                        reason,
                        ..
                    } => Some(format!(
                        "- Часы «{clock_name}»: {new_value}/{max_value} ({reason})\n"
                    )),
                    _ => None,
                })
                .collect();
            if !narrations.is_empty() {
                md.push_str("\n## Хроника событий\n\n");
                for block in narrations {
                    md.push_str(&block);
                    md.push('\n');
                }
            }
            send_document_plain(
                bot,
                &ctx.metrics,
                target,
                md.into_bytes(),
                "ironscribe-export.md",
                "Экспорт партии в Markdown.",
            )
            .await?;
        }
        Command::Topic => {
            if campaign.owner != user
                && !is_chat_admin(bot, &ctx.metrics, env.msg, env.from_id).await
            {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Переносить партию в другой топик может владелец партии или администратор чата.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            }
            try_or_report!(
                storage
                    .set_campaign_thread_id(&campaign.id, target.thread_id_i32())
                    .await,
                bot,
                target,
                ctx
            );
            if let Ok(Some(open)) = storage.get_open_window(&campaign.id).await {
                let mut anchor_html = if target.thread_id.is_some() {
                    format!(
                        "<b>Приключение «{}» перенесено в этот топик.</b>\n",
                        escape_html(&campaign.name)
                    )
                } else {
                    format!(
                        "<b>Привязка приключения «{}» к отдельному топику снята.</b>\n",
                        escape_html(&campaign.name)
                    )
                };
                let _ = writeln!(
                    anchor_html,
                    "Открыт текущий ход ({}).",
                    kind_label(open.kind)
                );
                anchor_html
                    .push_str("Чтобы походить в текущем ходе, ответьте реплаем на это сообщение.");
                let anchor = send_text_html(bot, &ctx.metrics, target, &anchor_html, None).await?;
                record_window_prompt_message(storage, &campaign.id, &open.id, anchor.id).await;
            } else {
                let reply_text = if target.thread_id.is_some() {
                    "Готово: партия привязана к этому топику. Автоматические сводки и напоминания будут приходить сюда."
                } else {
                    "Готово: привязка к отдельному топику снята (ответы пойдут в основной чат / General)."
                };
                let sent = send_plain(bot, &ctx.metrics, target, reply_text).await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            }
        }
        _ => {}
    }
    cmd_guard.mark_ok();
    Ok(())
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(skip_all, fields(chat_id = redact_chat_id_for_log(msg.chat.id.0)))]
async fn handle_command_inner(
    bot: TgBot,
    msg: Message,
    cmd: Command,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let Some(from) = msg.from.as_ref() else {
        return Ok(());
    };
    let target = ChatTarget::from_message(&msg);
    let chat = target.chat_id;
    let chat_id = chat.0;
    let user = to_domain_user(from.id.0);
    let is_private = msg.chat.is_private();
    let is_non_personal = is_non_personal_group_sender(&msg);
    let storage = ctx.coordinator.storage.clone();
    let (chat_type_lbl, chat_type_str, chat_title) = chat_meta(&msg.chat);
    let now_for_stats = now_ms();
    ctx.metrics
        .record_update(UpdateKind::Message, chat_type_lbl);
    let mut cmd_guard = CommandOutcomeGuard::new(ctx.metrics.clone(), cmd_label(&cmd));
    let _ = storage
        .upsert_bot_chat(chat_id, chat_type_str, chat_title, "active", now_for_stats)
        .await;
    let _ = storage
        .increment_chat_activity(chat_id, 0, 0, 1, now_for_stats)
        .await;
    log_biz_event(
        "command",
        chat_id,
        chat_title,
        None,
        &format!("{:?}", cmd_label(&cmd)),
    );

    let env = CmdEnv {
        bot: &bot,
        msg: &msg,
        ctx: &ctx,
        storage: &storage,
        target,
        chat,
        chat_id,
        user,
        from_id: from.id,
        is_private,
        is_non_personal,
    };

    match cmd {
        Command::Start(_)
        | Command::Help
        | Command::Rules
        | Command::Changelog
        | Command::ChangelogStatus
        | Command::ChangelogPost
        | Command::Cleanup(_)
        | Command::Brief(_) => Box::pin(cmd_info_and_settings(&env, cmd, &mut cmd_guard)).await,
        Command::NewOneshot(raw_arg) => {
            Box::pin(cmd_new_oneshot(&env, raw_arg, &mut cmd_guard)).await
        }
        Command::Donate
        | Command::PaySupport
        | Command::Terms
        | Command::Byok(_)
        | Command::Refund(_)
        | Command::Tags(_) => Box::pin(cmd_monetization_and_tags(&env, cmd, &mut cmd_guard)).await,
        Command::Join(_)
        | Command::Hero
        | Command::Rename(_)
        | Command::Rest
        | Command::Pause
        | Command::Resume => {
            let Some(campaign) = try_or_report!(
                storage.get_campaign_by_chat(chat_id).await,
                &bot,
                target,
                &ctx
            ) else {
                let sent = send_plain(
                    &bot,
                    &ctx.metrics,
                    target,
                    "Партия в этом чате не найдена. Запустите /new_oneshot.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            };
            Box::pin(cmd_campaign_party(&env, &campaign, cmd, &mut cmd_guard)).await
        }
        Command::Status
        | Command::Summary
        | Command::Map
        | Command::Extend
        | Command::Export
        | Command::Topic => {
            let Some(campaign) = try_or_report!(
                storage.get_campaign_by_chat(chat_id).await,
                &bot,
                target,
                &ctx
            ) else {
                let sent = send_plain(
                    &bot,
                    &ctx.metrics,
                    target,
                    "Партия в этом чате не найдена. Запустите /new_oneshot.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                cmd_guard.mark_ok();
                return Ok(());
            };
            Box::pin(cmd_campaign_views(&env, &campaign, cmd, &mut cmd_guard)).await
        }
    }
}

/// Handle Telegram group -> supergroup chat ID migration (e.g. when enabling Forum Topics).
pub fn handle_chat_migration(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_chat_migration_inner(bot, msg, ctx))
}

#[tracing::instrument(skip_all, fields(chat_id = redact_chat_id_for_log(msg.chat.id.0)))]
async fn handle_chat_migration_inner(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let storage = &ctx.coordinator.storage;
    let (old_id, new_id) = if let Some(to_id) = msg.migrate_to_chat_id() {
        (msg.chat.id.0, to_id.0)
    } else if let Some(from_id) = msg.migrate_from_chat_id() {
        (from_id.0, msg.chat.id.0)
    } else {
        return Ok(());
    };
    if old_id == new_id {
        return Ok(());
    }
    ctx.cleanup.cancel_chat(old_id).await;
    match storage.migrate_chat(old_id, new_id).await {
        Ok(rows) => {
            tracing::info!(
                old_chat_id = redact_chat_id_for_log(old_id),
                new_chat_id = redact_chat_id_for_log(new_id),
                migrated_campaigns = rows,
                "migrated group chat state to supergroup"
            );
            if rows > 0
                && let Ok(Some(campaign)) = storage.get_campaign_by_chat(new_id).await
            {
                ctx.stakes_messages
                    .lock()
                    .await
                    .retain(|(cid, _, _), _| cid != &campaign.id);
                let _ = storage.clear_window_stakes_messages(&campaign.id).await;
                if let Ok(Some(open)) = storage.get_open_window(&campaign.id).await {
                    let target = ChatTarget::from_db(new_id, campaign.telegram_thread_id);
                    let mut notice = format!(
                        "<b>Чат обновлен до супергруппы, партия «{}» перенесена.</b>\n",
                        escape_html(&campaign.name)
                    );
                    let _ = writeln!(notice, "Открыт текущий ход ({}).", kind_label(open.kind));
                    notice.push_str(
                        "Чтобы продолжить, ответьте реплаем на это сообщение или перенесите игру в нужный топик командой /topic.",
                    );
                    if let Ok(sent) =
                        send_text_html(&bot, &ctx.metrics, target, &notice, None).await
                    {
                        record_window_prompt_message(storage, &campaign.id, &open.id, sent.id)
                            .await;
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                old_chat_id = redact_chat_id_for_log(old_id),
                new_chat_id = redact_chat_id_for_log(new_id),
                error = %err,
                "migrate_chat failed"
            );
        }
    }
    Ok(())
}

pub fn handle_reply_action(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_action_inner(bot, msg, ctx, false))
}

pub fn handle_edited_action(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_action_inner(bot, msg, ctx, true))
}

async fn set_reaction_best_effort(
    bot: &TgBot,
    metrics: &Metrics,
    chat: ChatId,
    msg_id: MessageId,
    emoji: Option<&str>,
) {
    let list = match emoji {
        Some(e) => vec![ReactionType::Emoji {
            emoji: e.to_owned(),
        }],
        None => Vec::new(),
    };
    let _ = observe_tg(
        metrics,
        "setMessageReaction",
        bot.set_message_reaction(chat, msg_id).reaction(list).send(),
    )
    .await;
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(skip_all, fields(chat_id = redact_chat_id_for_log(msg.chat.id.0), is_edit))]
async fn handle_action_inner(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
    is_edit: bool,
) -> ResponseResult<()> {
    let Some(from) = msg.from.as_ref() else {
        return Ok(());
    };
    let Some(text) = msg.text() else {
        return Ok(());
    };
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Ok(());
    }

    let is_private = msg.chat.is_private();
    let target = ChatTarget::from_message(&msg);
    let chat = target.chat_id;

    if !is_private {
        let valid_reply = if let Some(bot_id) = ctx.bot_id() {
            is_real_reply_to_bot(&msg, bot_id)
        } else if let Some(reply) = msg.reply_to_message() {
            let is_topic_root =
                msg.is_topic_message && Some(reply.id) == msg.thread_id.map(|t| t.0);
            reply.from.as_ref().is_some_and(|f| f.is_bot)
                && reply.forum_topic_created().is_none()
                && !is_topic_root
        } else {
            false
        };
        if !valid_reply {
            return Ok(());
        }
        if let Some(reply) = msg.reply_to_message()
            && ctx.is_service_message(chat, reply.id).await
        {
            return Ok(());
        }
    }

    let user = to_domain_user(from.id.0);
    let now = now_ms();
    let storage = &ctx.coordinator.storage;
    let (chat_type_lbl, chat_type_str, chat_title) = chat_meta(&msg.chat);
    ctx.metrics.record_update(
        if is_edit {
            UpdateKind::EditedMessage
        } else {
            UpdateKind::Message
        },
        chat_type_lbl,
    );
    let _ = storage
        .upsert_bot_chat(chat.0, chat_type_str, chat_title, "active", now)
        .await;

    let Some(campaign) =
        try_or_report!(storage.get_campaign_by_chat(chat.0).await, bot, target, ctx)
    else {
        return Ok(());
    };

    // Ignore replies posted in an unrelated forum topic.
    if !is_private && campaign.telegram_thread_id != target.thread_id_i32() {
        return Ok(());
    }

    if is_non_personal_group_sender(&msg) {
        return reject_anonymous_player(&bot, target, &ctx).await;
    }

    if trimmed.chars().count() > MAX_ACTION_CHARS {
        let sent = send_plain(
            &bot,
            &ctx.metrics,
            target,
            "Заявка слишком длинная (максимум 1500 символов). Сократите описание действия и отправьте снова.",
        )
        .await?;
        schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
        return Ok(());
    }

    let open_window = storage.get_open_window(&campaign.id).await.ok().flatten();
    if is_edit {
        let Some(ref open) = open_window else {
            return Ok(());
        };
        if open
            .scoreboard_message_id
            .is_some_and(|boundary| i64::from(msg.id.0) <= boundary)
        {
            return Ok(());
        }
        if let Some(PlayerSlotState::ActionRecorded {
            source_message_id, ..
        }) = open.slots.get(&user)
            && *source_message_id != i64::from(msg.id.0)
        {
            return Ok(());
        }
    }
    if is_private && open_window.is_none() {
        return Ok(());
    }

    if let Some(reply) = msg.reply_to_message()
        && let Some(ref open) = open_window
        && open
            .scoreboard_message_id
            .is_some_and(|boundary| i64::from(reply.id.0) < boundary)
    {
        if is_edit {
            return Ok(());
        }
        let mut notice = format!(
            "<b>Это сообщение относится к прошлому ходу, он уже закрыт.</b>\nСейчас открыт текущий ход ({}).",
            kind_label(open.kind),
        );
        if let Ok(Some(summary)) = storage.get_latest_episode_summary(&campaign.id).await {
            let recent: Vec<&str> = summary
                .entries
                .iter()
                .rev()
                .take(2)
                .map(|entry| entry.text.as_str())
                .collect();
            if !recent.is_empty() {
                notice.push_str("\n\n<b>Что изменилось:</b>");
                for item in recent.into_iter().rev() {
                    let _ = write!(notice, "\n- {}", escape_html(item));
                }
            }
        }
        notice.push_str(
            "\n\nЧтобы походить в текущем ходе, ответьте реплаем на последнее сообщение мастера.",
        );
        let sent = send_text_html(&bot, &ctx.metrics, target, &notice, None).await?;
        schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
        return Ok(());
    }

    // Visual ack via valid Bot API 10.5 reaction ("👀" -> "✍" or "👌", clear on error).
    if !is_edit {
        set_reaction_best_effort(&bot, &ctx.metrics, chat, msg.id, Some("👀")).await;
    }

    let (window_id, action_rev, stakes) = match Box::pin(ctx.coordinator.submit_action(
        &campaign.id,
        user,
        trimmed.to_owned(),
        i64::from(msg.id.0),
        now,
    ))
    .await
    {
        Ok(SubmitOutcome::ActionRecorded {
            window_id,
            action_rev,
            stakes,
        }) => (window_id, action_rev, stakes),
        Ok(SubmitOutcome::QuestionAnswered { answer }) => {
            if !is_edit {
                set_reaction_best_effort(&bot, &ctx.metrics, chat, msg.id, Some("👌")).await;
            }
            send_markdown_chunked(&bot, &ctx.metrics, target, &answer, Some(msg.id)).await?;
            return Ok(());
        }
        Err(EngineError::NoOpenWindow) => {
            if !is_edit {
                set_reaction_best_effort(&bot, &ctx.metrics, chat, msg.id, None).await;
            }
            let sent = send_plain(&bot, &ctx.metrics, target, "Сейчас нет активного хода.").await?;
            schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Err(err) => {
            if !is_edit {
                set_reaction_best_effort(&bot, &ctx.metrics, chat, msg.id, Some("🤔")).await;
            }
            return report_error_with_ctx(&bot, target, &ctx, err).await;
        }
    };

    if !is_edit {
        set_reaction_best_effort(&bot, &ctx.metrics, chat, msg.id, Some("✍")).await;
    }

    let fresh_window = storage.get_open_window(&campaign.id).await.ok().flatten();
    let expires_at = fresh_window.as_ref().map_or_else(
        || now.saturating_add(CALLBACK_TTL_MS),
        |w| callback_expiry_for_window(w, now),
    );

    let token = short_token();
    try_or_report!(
        storage
            .put_ui_callback(&UiCallback {
                token: token.clone(),
                campaign_id: campaign.id.clone(),
                user_id: user,
                action_kind: "roll_now".to_string(),
                payload: json!({
                    "window_id": window_id.0,
                    "action_rev": action_rev,
                    "reply_to": msg.id.0,
                }),
                expires_at_ms: expires_at,
            })
            .await,
        bot,
        target,
        ctx
    );

    let confirm_label = if stakes.requires_roll() {
        "🎲 Рискнуть"
    } else {
        "✅ Подтвердить действие"
    };
    let mut row = vec![InlineKeyboardButton::callback(
        confirm_label,
        format!("{CB_PREFIX_ROLL}{token}"),
    )];
    if stakes.requires_roll() && !stakes.safe_fallback.trim().is_empty() {
        let sf_token = short_token();
        if storage
            .put_ui_callback(&UiCallback {
                token: sf_token.clone(),
                campaign_id: campaign.id.clone(),
                user_id: user,
                action_kind: "safe_fallback".to_string(),
                payload: json!({
                    "window_id": window_id.0,
                    "action_rev": action_rev,
                    "reply_to": msg.id.0,
                }),
                expires_at_ms: expires_at,
            })
            .await
            .is_ok()
        {
            row.push(InlineKeyboardButton::callback(
                "🛡 Безопасно",
                format!("{CB_PREFIX_SAFE}{sf_token}"),
            ));
        }
    }
    let chars = storage
        .list_characters(&campaign.id)
        .await
        .unwrap_or_default();
    let mut rows = vec![row];
    if stakes.requires_roll() {
        let has_inspiration = chars
            .iter()
            .find(|c| c.owner == user)
            .is_some_and(|c| c.inspiration);
        let already_aided = storage
            .get_campaign_projection(&campaign.id)
            .await
            .ok()
            .flatten()
            .is_some_and(|p| p.aided_users.contains_key(&user));
        if has_inspiration && !already_aided {
            rows.push(vec![InlineKeyboardButton::callback(
                "✨ Потратить вдохновение (+преимущество)",
                format!("{CB_PREFIX_INSPIRATION}spend"),
            )]);
        }
    }
    let keyboard = InlineKeyboardMarkup::new(rows);
    let names: HashMap<UserId, String> = chars.into_iter().map(|c| (c.owner, c.name)).collect();
    let hero_name = names.get(&user).map(String::as_str);
    let card_html = format_stakes_card(hero_name, &stakes);

    let key = (campaign.id.clone(), user, window_id.clone());
    let cached_msg = { ctx.stakes_messages.lock().await.get(&key).copied() };
    let db_msg = fresh_window
        .as_ref()
        .and_then(|w| w.slot_stakes_message_id(user))
        .and_then(|id| i32::try_from(id).ok())
        .map(MessageId);
    let existing_msg = cached_msg.or(db_msg);

    if existing_msg.is_some() {
        ctx.metrics.record_action_edited();
    } else {
        ctx.metrics.record_turn_submitted();
        let _ = storage.increment_chat_activity(chat.0, 1, 0, 0, now).await;
    }
    log_biz_event(
        if existing_msg.is_some() {
            "action_edited"
        } else {
            "turn_submitted"
        },
        chat.0,
        chat_title,
        Some(&campaign.id.0),
        "player reply recorded",
    );

    if let Some(msg_id) = existing_msg {
        ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
        if observe_tg(
            &ctx.metrics,
            "editMessageText",
            bot.edit_message_text(chat, msg_id, &card_html)
                .parse_mode(ParseMode::Html)
                .reply_markup(keyboard.clone())
                .send(),
        )
        .await
        .is_ok()
        {
            return Ok(());
        }
    }
    let sent = send_text_html_reply(
        &bot,
        &ctx.metrics,
        target,
        &card_html,
        Some(keyboard),
        Some(msg.id),
    )
    .await?;
    {
        let mut map = ctx.stakes_messages.lock().await;
        if map.len() >= 1024 {
            map.clear();
        }
        map.insert(key, sent.id);
    }
    let _ = ctx
        .coordinator
        .set_slot_stakes_message_id(&campaign.id, &window_id, user, i64::from(sent.id.0))
        .await;
    Ok(())
}

pub fn handle_callback(
    bot: TgBot,
    q: CallbackQuery,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_callback_inner(bot, q, ctx))
}

#[allow(clippy::too_many_lines)]
async fn handle_v012_callback(
    bot: &TgBot,
    q: &CallbackQuery,
    ctx: &Arc<BotContext>,
    data: &str,
    user: UserId,
) -> ResponseResult<()> {
    if let Some(secret_id) = data.strip_prefix(CB_PREFIX_SECRET) {
        crate::v012::deliver_secret_ephemeral_or_deeplink(
            bot,
            &ctx.metrics,
            &ctx.coordinator.storage,
            q,
            secret_id,
            ctx.bot_username(),
        )
        .await;
        return Ok(());
    }
    if let Some(product_id) = data.strip_prefix(CB_PREFIX_PAY) {
        let _ = bot.answer_callback_query(q.id.clone()).send().await;
        if ctx.monetization.stars_payments_enabled
            && let Some(msg) = q.message.as_ref()
            && let Err(err) = crate::v012::send_stars_invoice(
                bot,
                &ctx.metrics,
                msg.chat().id,
                user.0,
                product_id,
            )
            .await
        {
            let target = ChatTarget::from_db(msg.chat().id.0, None);
            let _ = send_plain(
                bot,
                &ctx.metrics,
                target,
                &format!("Не удалось открыть счет: {err}"),
            )
            .await;
        }
        return Ok(());
    }
    if let Some(fmt_arg) = data.strip_prefix(CB_PREFIX_FORMAT) {
        let _ = bot.answer_callback_query(q.id.clone()).send().await;
        if let Some(msg) = q.message.as_ref() {
            let (code, theme_opt) = fmt_arg
                .split_once(':')
                .map_or((fmt_arg, None), |(c, t)| (c, (!t.is_empty()).then_some(t)));
            let c_mode = match code {
                "2" => dnd_domain::model::CampaignMode::Evening,
                "3" => dnd_domain::model::CampaignMode::Saga,
                _ => dnd_domain::model::CampaignMode::Oneshot,
            };
            let chat_id = msg.chat().id.0;
            let thread_id = msg
                .regular_message()
                .and_then(|m| m.thread_id)
                .map(|t| t.0.0);
            let is_private = chat_id > 0;
            let target = ChatTarget::from_db(chat_id, thread_id);
            if let Err(reason) = crate::v012::check_generation_quota(
                &ctx.coordinator.storage,
                &ctx.monetization,
                chat_id,
                c_mode,
                now_ms(),
            )
            .await
            {
                let _ = send_plain(bot, &ctx.metrics, target, &reason).await;
                return Ok(());
            }
            let Some(gen_guard) = ctx.try_begin_generation(chat_id) else {
                let _ = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Приключение уже генерируется для этого чата, подождите несколько секунд.",
                )
                .await;
                return Ok(());
            };
            let bg_bot = bot.clone();
            let bg_ctx = ctx.clone();
            let owned_theme = theme_opt.map(str::to_owned);
            ctx.tasks.spawn(async move {
                let _gen_guard = gen_guard;
                let progress =
                    GenerationProgress::start(&bg_bot, bg_ctx.metrics.clone(), target, now_ms())
                        .await;
                let res = Box::pin(bg_ctx.coordinator.start_oneshot_with_length(
                    chat_id,
                    thread_id,
                    user,
                    WindowPreset::Standard12h,
                    OneshotMode::Generated {
                        theme: owned_theme.as_deref(),
                    },
                    c_mode,
                    now_ms(),
                ))
                .await;
                if let Some(p) = progress {
                    p.finish(&bg_ctx).await;
                }
                match res {
                    Ok((camp, win)) => {
                        if bg_ctx.monetization.stars_payments_enabled
                            && matches!(
                                c_mode,
                                dnd_domain::model::CampaignMode::Evening
                                    | dnd_domain::model::CampaignMode::Saga
                            )
                            && !bg_ctx
                                .coordinator
                                .storage
                                .consume_chat_credit(chat_id, c_mode)
                                .await
                                .unwrap_or(false)
                        {
                            tracing::warn!(
                                chat_id,
                                mode = ?c_mode,
                                "campaign created but credit deduction returned false"
                            );
                        }
                        let _ = send_started_oneshot(
                            &bg_bot,
                            target,
                            &bg_ctx,
                            &camp,
                            &win,
                            is_private,
                            now_ms(),
                        )
                        .await;
                    }
                    Err(err) => {
                        let _ = report_error_with_ctx(&bg_bot, target, &bg_ctx, err).await;
                    }
                }
            });
        }
        return Ok(());
    }
    if let Some(msg) = q.message.as_ref() {
        let target = ChatTarget::from_db(msg.chat().id.0, None);
        let storage = &ctx.coordinator.storage;
        let camp_opt = storage
            .get_campaign_by_chat(msg.chat().id.0)
            .await
            .ok()
            .flatten();
        let Some(camp) = camp_opt else {
            let _ = bot
                .answer_callback_query(q.id.clone())
                .text("Нет активной партии.")
                .show_alert(true)
                .send()
                .await;
            return Ok(());
        };
        let resolve_lock = ctx.campaign_resolve_lock(&camp.id).await;
        let _resolve_guard = resolve_lock.lock().await;
        let reply_text = if let Some(ability_id) = data.strip_prefix(CB_PREFIX_ABILITY) {
            ctx.coordinator
                .use_class_ability(&camp.id, user, ability_id, None, now_ms())
                .await
                .map_err(|e| v012_callback_alert(&e))
        } else if let Some(target_uid) = data
            .strip_prefix(CB_PREFIX_AID)
            .and_then(|s| s.parse::<i64>().ok())
        {
            ctx.coordinator
                .aid_ally(&camp.id, user, UserId(target_uid), now_ms())
                .await
                .map_err(|e| v012_callback_alert(&e))
        } else if let Some(downed_uid) = data
            .strip_prefix(CB_PREFIX_REVIVE)
            .and_then(|s| s.parse::<i64>().ok())
        {
            ctx.coordinator
                .revive_ally(&camp.id, user, UserId(downed_uid), now_ms())
                .await
                .map_err(|e| v012_callback_alert(&e))
        } else if let Some(rest_kind) = data.strip_prefix(CB_PREFIX_REST) {
            let is_long = rest_kind == "long";
            ctx.coordinator
                .take_party_rest(&camp.id, user, is_long, now_ms())
                .await
                .map_err(|e| v012_callback_alert(&e))
        } else if let Some(perk_arg) = data.strip_prefix(CB_PREFIX_PERK) {
            if let Some((uid_s, perk_id)) = perk_arg.split_once(':')
                && uid_s.parse::<i64>().ok() == Some(user.0)
            {
                ctx.coordinator
                    .apply_level_perk(&camp.id, user, perk_id, now_ms())
                    .await
                    .map_err(|e| v012_callback_alert(&e))
            } else {
                Err("Эта кнопка предназначена другому игроку.".to_owned())
            }
        } else if let Some(owner_s) = data.strip_prefix(CB_PREFIX_SHARE_HERO) {
            if owner_s.parse::<i64>().ok() == Some(user.0) {
                if let Ok(chars) = storage.list_characters(&camp.id).await
                    && let Some(sheet) = chars.into_iter().find(|c| c.owner == user)
                {
                    let _ =
                        send_text_html(bot, &ctx.metrics, target, &format_hero_card(&sheet), None)
                            .await;
                    let _ = bot.answer_callback_query(q.id.clone()).send().await;
                    return Ok(());
                }
                Err("Герой не найден.".to_owned())
            } else {
                Err("Поделиться карточкой может только ее владелец.".to_owned())
            }
        } else {
            ctx.coordinator
                .spend_inspiration_now(&camp.id, user, now_ms())
                .await
                .map_err(|e| v012_callback_alert(&e))
        };
        match reply_text {
            Ok(text) => {
                let _ = bot.answer_callback_query(q.id.clone()).send().await;
                let _ = send_plain(bot, &ctx.metrics, target, &text).await;
            }
            Err(err) => {
                let _ = bot
                    .answer_callback_query(q.id.clone())
                    .text(err)
                    .show_alert(true)
                    .send()
                    .await;
            }
        }
    }
    Ok(())
}

#[tracing::instrument(skip_all)]
async fn handle_callback_inner(
    bot: TgBot,
    q: CallbackQuery,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let user = to_domain_user(q.from.id.0);
    let (cb_chat_type, cb_chat_title) =
        q.message
            .as_ref()
            .map_or((ChatTypeLabel::Group, None), |m| {
                let meta = chat_meta(m.chat());
                (meta.0, meta.2)
            });
    ctx.metrics
        .record_update(UpdateKind::CallbackQuery, cb_chat_type);

    let Some(data) = q.data.as_deref() else {
        return Ok(());
    };
    if data == CB_NOOP_DISABLED {
        let _ = observe_tg(
            &ctx.metrics,
            "answerCallbackQuery",
            bot.answer_callback_query(q.id).send(),
        )
        .await;
        return Ok(());
    }
    if let Some(details_payload) = data.strip_prefix(CB_PREFIX_DETAILS) {
        Box::pin(crate::short_post::handle_details_callback(
            &bot,
            &ctx.metrics,
            &ctx.coordinator.storage,
            &q,
            details_payload,
            ctx.bot_username(),
            false,
        ))
        .await;
        return Ok(());
    }
    if let Some(page_payload) = data.strip_prefix(CB_PREFIX_DETAILS_PAGE) {
        Box::pin(crate::short_post::handle_details_callback(
            &bot,
            &ctx.metrics,
            &ctx.coordinator.storage,
            &q,
            page_payload,
            ctx.bot_username(),
            true,
        ))
        .await;
        return Ok(());
    }
    if data.starts_with(CB_PREFIX_SECRET)
        || data.starts_with(CB_PREFIX_PAY)
        || data.starts_with(CB_PREFIX_FORMAT)
        || data.starts_with(CB_PREFIX_ABILITY)
        || data.starts_with(CB_PREFIX_AID)
        || data.starts_with(CB_PREFIX_REVIVE)
        || data.starts_with(CB_PREFIX_REST)
        || data.starts_with(CB_PREFIX_PERK)
        || data.starts_with(CB_PREFIX_SHARE_HERO)
        || data.starts_with(CB_PREFIX_INSPIRATION)
    {
        return Box::pin(handle_v012_callback(&bot, &q, &ctx, data, user)).await;
    }
    Box::pin(handle_ui_token_callback(
        &bot,
        &q,
        &ctx,
        data,
        user,
        cb_chat_title,
    ))
    .await
}

#[allow(clippy::too_many_lines)]
async fn handle_ui_token_callback(
    bot: &TgBot,
    q: &CallbackQuery,
    ctx: &Arc<BotContext>,
    data: &str,
    user: UserId,
    cb_chat_title: Option<&str>,
) -> ResponseResult<()> {
    let cancel_token = data
        .strip_prefix(CB_PREFIX_RESTART_CANCEL)
        .or_else(|| data.strip_prefix(CANCEL_ONESHOT_PREFIX));
    let token = cancel_token
        .or_else(|| data.strip_prefix(CB_PREFIX_ROLL))
        .or_else(|| data.strip_prefix(CB_PREFIX_SAFE))
        .or_else(|| data.strip_prefix(CB_PREFIX_JOIN))
        .or_else(|| data.strip_prefix(CB_PREFIX_VOTE))
        .or_else(|| data.strip_prefix(CB_PREFIX_RESTART_OK))
        .unwrap_or(data);

    let callback_target = q
        .message
        .as_ref()
        .and_then(|m| m.regular_message())
        .map(ChatTarget::from_message);
    let callback_msg_id = q
        .message
        .as_ref()
        .map(teloxide::types::MaybeInaccessibleMessage::id);
    let is_private_cb = q.message.as_ref().is_some_and(|m| m.chat().is_private());

    if cancel_token.is_none() && token == INFO_RULES_CALLBACK {
        let _ = observe_tg(
            &ctx.metrics,
            "answerCallbackQuery",
            bot.answer_callback_query(q.id.clone()).send(),
        )
        .await;
        if let Some(msg) = q.message.as_ref() {
            let target =
                callback_target.unwrap_or_else(|| ChatTarget::from_db(msg.chat().id.0, None));
            let sent = send_text_html(
                bot,
                &ctx.metrics,
                target,
                &rules_guide_html(ctx.donate_url.as_deref()),
                None,
            )
            .await?;
            schedule_service_cleanup(bot, ctx, target.chat_id, sent.id).await;
        }
        return Ok(());
    }

    let storage = &ctx.coordinator.storage;
    let now = now_ms();
    let cb = match storage.get_ui_callback(token, now).await {
        Ok(Some(cb)) if cb.user_id == SHARED_BUTTON_USER || cb.user_id == user => {
            let _ = observe_tg(
                &ctx.metrics,
                "answerCallbackQuery",
                bot.answer_callback_query(q.id.clone()).send(),
            )
            .await;
            cb
        }
        Ok(Some(_)) => {
            let _ = observe_tg(
                &ctx.metrics,
                "answerCallbackQuery",
                bot.answer_callback_query(q.id.clone())
                    .text("Эта кнопка принадлежит другому игроку.")
                    .send(),
            )
            .await;
            return Ok(());
        }
        Ok(None) => {
            let _ = observe_tg(
                &ctx.metrics,
                "answerCallbackQuery",
                bot.answer_callback_query(q.id.clone())
                    .text("Кнопка устарела.")
                    .send(),
            )
            .await;
            return Ok(());
        }
        Err(err) => {
            tracing::warn!("get_ui_callback({token}): {err}");
            let _ = observe_tg(
                &ctx.metrics,
                "answerCallbackQuery",
                bot.answer_callback_query(q.id.clone()).send(),
            )
            .await;
            return Ok(());
        }
    };

    let Some(campaign) = storage.get_campaign(&cb.campaign_id).await.ok().flatten() else {
        return Ok(());
    };
    let target = callback_target.unwrap_or_else(|| {
        ChatTarget::from_db(campaign.telegram_chat_id, campaign.telegram_thread_id)
    });
    let chat = target.chat_id;

    if cancel_token.is_some() && cb.action_kind != "replace_oneshot" {
        return Ok(());
    }
    match cb.action_kind.as_str() {
        "replace_oneshot" => {
            if let Some(msg_id) = callback_msg_id {
                ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
            }
            let Some(callback_target) = callback_target else {
                return Ok(());
            };
            let requested_thread = cb.payload.get("thread_id").and_then(Value::as_i64);
            let Some(window_id) = cb.payload.get("window_id").and_then(Value::as_str) else {
                return Ok(());
            };
            if cb.user_id != user
                || callback_target.chat_id.0 != campaign.telegram_chat_id
                || callback_target.thread_id_i32().map(i64::from) != requested_thread
            {
                return Ok(());
            }
            if !try_or_report!(
                storage.consume_oneshot_confirmation(token, user, now).await,
                bot,
                target,
                ctx
            ) {
                let sent = send_plain(
                    bot,
                    &ctx.metrics,
                    target,
                    "Подтверждение уже использовано или устарело.",
                )
                .await?;
                schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                return Ok(());
            }
            if let Some(msg_id) = callback_msg_id {
                clear_inline_buttons(bot, &ctx.metrics, chat, msg_id).await;
            }
            if cancel_token.is_some() {
                let sent =
                    send_plain(bot, &ctx.metrics, target, "Текущая партия продолжается.").await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
                return Ok(());
            }
            let window_id = WindowId(window_id.to_owned());
            let requested_arg = cb
                .payload
                .get("arg")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if matches!(
                parse_oneshot_mode(&requested_arg),
                OneshotMode::Generated { .. }
            ) {
                let Some(gen_guard) = ctx.try_begin_generation(chat.0) else {
                    let sent = send_plain(
                        bot,
                        &ctx.metrics,
                        target,
                        "Приключение уже генерируется для этого чата, подождите несколько секунд.",
                    )
                    .await?;
                    schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                    return Ok(());
                };
                let bg_bot = bot.clone();
                let bg_ctx = ctx.clone();
                let prev_campaign_id = cb.campaign_id.clone();
                let span = tracing::info_span!(
                    "oneshot.replace_generate",
                    chat_id = redact_chat_id_for_log(chat.0),
                    campaign_id = %prev_campaign_id.0,
                );
                ctx.tasks.spawn(
                    async move {
                        let _gen_guard = gen_guard;
                        let progress =
                            GenerationProgress::start(&bg_bot, bg_ctx.metrics.clone(), target, now)
                                .await;
                        let mode = parse_oneshot_mode(&requested_arg);
                        let replace_res = Box::pin(bg_ctx.coordinator.replace_oneshot_with_mode(
                            chat.0,
                            target.thread_id_i32(),
                            user,
                            &prev_campaign_id,
                            &window_id,
                            mode,
                            now_ms(),
                        ))
                        .await;
                        if let Some(p) = progress {
                            p.finish(&bg_ctx).await;
                        }
                        match replace_res {
                            Ok((campaign, window)) => {
                                if let Err(err) = send_started_oneshot(
                                    &bg_bot,
                                    target,
                                    &bg_ctx,
                                    &campaign,
                                    &window,
                                    is_private_cb,
                                    now_ms(),
                                )
                                .await
                                {
                                    tracing::warn!(
                                        chat_id = redact_chat_id_for_log(chat.0),
                                        campaign_id = %campaign.id.0,
                                        error = %err,
                                        "send_started_oneshot after replace failed; retrying once"
                                    );
                                    tokio::time::sleep(Duration::from_secs(2)).await;
                                    if let Err(err2) = send_started_oneshot(
                                        &bg_bot,
                                        target,
                                        &bg_ctx,
                                        &campaign,
                                        &window,
                                        is_private_cb,
                                        now_ms(),
                                    )
                                    .await
                                    {
                                        tracing::error!(
                                            chat_id = redact_chat_id_for_log(chat.0),
                                            campaign_id = %campaign.id.0,
                                            error = %err2,
                                            "send_started_oneshot after replace retry failed"
                                        );
                                    }
                                }
                            }
                            Err(err) => {
                                let _ = report_error_with_ctx(&bg_bot, target, &bg_ctx, err).await;
                            }
                        }
                    }
                    .instrument(span),
                );
                return Ok(());
            }
            let mode = parse_oneshot_mode(&requested_arg);
            let (campaign, window) = try_or_report!(
                Box::pin(ctx.coordinator.replace_oneshot_with_mode(
                    chat.0,
                    target.thread_id_i32(),
                    user,
                    &cb.campaign_id,
                    &window_id,
                    mode,
                    now,
                ))
                .await,
                bot,
                target,
                ctx
            );
            send_started_oneshot(bot, target, ctx, &campaign, &window, is_private_cb, now).await?;
        }
        "roll_now" => {
            if let Some(msg_id) = callback_msg_id {
                ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
            }
            let expected_window_id = cb
                .payload
                .get("window_id")
                .and_then(Value::as_str)
                .map(|s| WindowId(s.to_owned()));
            let expected_rev = cb
                .payload
                .get("action_rev")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            let reply_to = cb
                .payload
                .get("reply_to")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .map(MessageId);

            if let Some(ref exp_win) = expected_window_id {
                match storage.get_open_window(&cb.campaign_id).await {
                    Ok(Some(open)) if &open.id == exp_win => {}
                    Ok(_) => {
                        if let Some(msg_id) = callback_msg_id {
                            clear_inline_buttons(bot, &ctx.metrics, chat, msg_id).await;
                        }
                        let sent = send_plain(
                            bot,
                            &ctx.metrics,
                            target,
                            "Эта карточка ставок относится к прошлому ходу.",
                        )
                        .await?;
                        schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                        return Ok(());
                    }
                    Err(_) => {}
                }
            }

            let locked = try_or_report!(
                ctx.coordinator
                    .lock_roll_or_ready(
                        &cb.campaign_id,
                        user,
                        expected_window_id.as_ref(),
                        expected_rev,
                        now,
                    )
                    .await,
                bot,
                target,
                ctx
            );

            ctx.stakes_messages.lock().await.remove(&(
                cb.campaign_id.clone(),
                user,
                locked.window_id.clone(),
            ));

            if let Some(msg_id) = callback_msg_id {
                let badge = match (&locked.roll, locked.outcome, locked.ready_to_resolve) {
                    (Some(r), Some(out), true) => {
                        format!("🎲 {} · {} (мастер пишет...)", r.total, out.label_ru())
                    }
                    (Some(r), Some(out), false) => format!("🎲 {} · {}", r.total, out.label_ru()),
                    (Some(r), None, true) => format!("🎲 {} (мастер пишет...)", r.total),
                    (Some(r), None, false) => format!("🎲 {}", r.total),
                    (None, _, true) => "✅ Подтверждено (мастер пишет...)".to_owned(),
                    (None, _, false) => "✅ Подтверждено".to_owned(),
                };
                set_disabled_result_button(bot, &ctx.metrics, chat, msg_id, &badge).await;
                schedule_service_cleanup(bot, ctx, chat, msg_id).await;
            }

            // Spawn resolution BEFORE replying so a transient Telegram send failure never stalls the turn.
            if locked.ready_to_resolve {
                spawn_window_resolution(
                    bot.clone(),
                    target,
                    ctx.clone(),
                    cb.campaign_id.clone(),
                    locked.window_id.clone(),
                    None,
                    "resolved",
                );
            }

            if locked.already_locked {
                return Ok(());
            }

            let names = load_player_names(ctx, &campaign.id).await;
            let hero_prefix = names
                .get(&user)
                .map(|n| format!("<b>{}</b> · ", escape_html(n)))
                .unwrap_or_default();

            let mut text = match (&locked.roll, locked.outcome) {
                (Some(r), out) => {
                    ctx.metrics.record_roll(extract_natural_d20(r));
                    let _ = storage
                        .increment_chat_activity(campaign.telegram_chat_id, 0, 1, 0, now)
                        .await;
                    log_biz_event(
                        "dice_roll",
                        campaign.telegram_chat_id,
                        cb_chat_title,
                        Some(&campaign.id.0),
                        &r.to_string(),
                    );
                    if let Some(verdict) = out {
                        format!(
                            "{hero_prefix}Бросок: <code>{}</code> ({})",
                            escape_html(&r.to_string()),
                            verdict.label_ru()
                        )
                    } else {
                        format!(
                            "{hero_prefix}Бросок: <code>{}</code>",
                            escape_html(&r.to_string())
                        )
                    }
                }
                (None, _) => format!("{hero_prefix}Действие зафиксировано."),
            };

            if locked.ready_to_resolve {
                text.push_str("\n<i>Все сходили, мастер пишет итог хода...</i>");
            } else if let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                && open_window.id == locked.window_id
            {
                let waiting = format_waiting_summary(&open_window, &names, !is_private_cb);
                if !waiting.is_empty() {
                    let _ = write!(text, "\n{waiting}");
                }
            }
            if let Err(err) =
                send_text_html_reply(bot, &ctx.metrics, target, &text, None, reply_to).await
            {
                tracing::warn!(
                    chat_id = redact_chat_id_for_log(chat.0),
                    error = %err,
                    "failed to send roll confirmation message"
                );
            }
        }
        "safe_fallback" => {
            if let Some(msg_id) = callback_msg_id {
                ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
            }
            let expected_window_id = cb
                .payload
                .get("window_id")
                .and_then(Value::as_str)
                .map(|s| WindowId(s.to_owned()));
            let expected_rev = cb
                .payload
                .get("action_rev")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok());
            let reply_to = cb
                .payload
                .get("reply_to")
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .map(MessageId);

            if let Some(ref exp_win) = expected_window_id {
                match storage.get_open_window(&cb.campaign_id).await {
                    Ok(Some(open)) if &open.id == exp_win => {}
                    Ok(_) => {
                        if let Some(msg_id) = callback_msg_id {
                            clear_inline_buttons(bot, &ctx.metrics, chat, msg_id).await;
                        }
                        let sent = send_plain(
                            bot,
                            &ctx.metrics,
                            target,
                            "Эта карточка ставок относится к прошлому ходу.",
                        )
                        .await?;
                        schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                        return Ok(());
                    }
                    Err(_) => {}
                }
            }

            let locked = try_or_report!(
                ctx.coordinator
                    .lock_safe_fallback(
                        &cb.campaign_id,
                        user,
                        expected_window_id.as_ref(),
                        expected_rev,
                    )
                    .await,
                bot,
                target,
                ctx
            );

            ctx.stakes_messages.lock().await.remove(&(
                cb.campaign_id.clone(),
                user,
                locked.window_id.clone(),
            ));

            if let Some(msg_id) = callback_msg_id {
                let badge = if locked.ready_to_resolve {
                    "🛡 Безопасно (мастер пишет...)"
                } else {
                    "🛡 Безопасный вариант"
                };
                set_disabled_result_button(bot, &ctx.metrics, chat, msg_id, badge).await;
                schedule_service_cleanup(bot, ctx, chat, msg_id).await;
            }

            // Spawn resolution BEFORE replying so a transient Telegram send failure never stalls the turn.
            if locked.ready_to_resolve {
                spawn_window_resolution(
                    bot.clone(),
                    target,
                    ctx.clone(),
                    cb.campaign_id.clone(),
                    locked.window_id.clone(),
                    None,
                    "resolved_safe_fallback",
                );
            }

            let names = load_player_names(ctx, &campaign.id).await;
            let hero_prefix = names
                .get(&user)
                .map(|n| format!("<b>{}</b> · ", escape_html(n)))
                .unwrap_or_default();
            let mut text = format!(
                "{hero_prefix}Выбран безопасный вариант (без броска): {}",
                escape_html(&locked.fallback_text)
            );
            if locked.ready_to_resolve {
                text.push_str("\n<i>Все сходили, мастер пишет итог хода...</i>");
            } else if let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                && open_window.id == locked.window_id
            {
                let waiting = format_waiting_summary(&open_window, &names, !is_private_cb);
                if !waiting.is_empty() {
                    let _ = write!(text, "\n{waiting}");
                }
            }
            if let Err(err) =
                send_text_html_reply(bot, &ctx.metrics, target, &text, None, reply_to).await
            {
                tracing::warn!(
                    chat_id = redact_chat_id_for_log(chat.0),
                    error = %err,
                    "failed to send safe-fallback confirmation message"
                );
            }
        }
        "join_fighter" | "join_rogue" | "join_cleric" | "join_wizard" => {
            // Verify this join button still belongs to the chat's active campaign.
            match storage.get_campaign_by_chat(chat.0).await {
                Ok(Some(active)) if active.id == cb.campaign_id => {}
                Ok(_) => {
                    if let Some(msg_id) = callback_msg_id {
                        clear_inline_buttons(bot, &ctx.metrics, chat, msg_id).await;
                    }
                    let sent = send_plain(
                        bot,
                        &ctx.metrics,
                        target,
                        "Эта кнопка относится к прошлой партии. Чтобы вступить в текущую, введите /join.",
                    )
                    .await?;
                    schedule_error_cleanup(bot, ctx, chat, sent.id).await;
                    return Ok(());
                }
                Err(err) => return report_error_with_ctx(bot, target, ctx, err).await,
            }
            let archetype = match cb.action_kind.as_str() {
                "join_fighter" => PregenArchetype::Fighter,
                "join_rogue" => PregenArchetype::Rogue,
                "join_cleric" => PregenArchetype::Cleric,
                _ => PregenArchetype::Wizard,
            };
            let sheet = try_or_report!(
                ctx.coordinator
                    .join_with_pregen(&cb.campaign_id, user, archetype)
                    .await,
                bot,
                target,
                ctx
            );
            send_text_html(bot, &ctx.metrics, target, &format_hero_card(&sheet), None).await?;
        }
        "pause" => {
            let ready_window = try_or_report!(
                ctx.coordinator.pause_player(&cb.campaign_id, user).await,
                bot,
                target,
                ctx
            );
            let sent = send_plain(
                bot,
                &ctx.metrics,
                target,
                "Ваш герой на паузе. Вернуться: /resume.",
            )
            .await?;
            schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            if let Some(ready_window_id) = ready_window {
                spawn_window_resolution(
                    bot.clone(),
                    target,
                    ctx.clone(),
                    cb.campaign_id.clone(),
                    ready_window_id,
                    None,
                    "resolved_after_pause",
                );
            }
        }
        "vote" => {
            if let Some(msg_id) = callback_msg_id {
                ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
            }
            let Some(option_id) = cb.payload.get("option_id").and_then(Value::as_str) else {
                return Ok(());
            };
            let expected_window_id = cb
                .payload
                .get("window_id")
                .and_then(Value::as_str)
                .map(|s| WindowId(s.to_owned()));
            let locked = try_or_report!(
                ctx.coordinator
                    .lock_vote(
                        &cb.campaign_id,
                        user,
                        expected_window_id.as_ref(),
                        option_id
                    )
                    .await,
                bot,
                target,
                ctx
            );
            ctx.metrics.record_vote_cast();
            if locked.ready_to_resolve {
                if let Some(msg_id) = callback_msg_id {
                    set_disabled_result_button(
                        bot,
                        &ctx.metrics,
                        chat,
                        msg_id,
                        "⏳ Подводим итог голосования...",
                    )
                    .await;
                }
                spawn_window_resolution(
                    bot.clone(),
                    target,
                    ctx.clone(),
                    cb.campaign_id.clone(),
                    locked.window_id.clone(),
                    callback_msg_id,
                    "resolved_vote",
                );
            } else {
                let names = load_player_names(ctx, &campaign.id).await;
                let hero_prefix = names
                    .get(&user)
                    .map(|n| format!("<b>{}</b>: ", escape_html(n)))
                    .unwrap_or_default();
                let mut text = format!("{hero_prefix}голос учтен.");
                if let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                    && open_window.id == locked.window_id
                {
                    let waiting = format_waiting_summary(&open_window, &names, !is_private_cb);
                    if !waiting.is_empty() {
                        let _ = write!(text, "\n{waiting}");
                    }
                }
                let sent = send_text_html(bot, &ctx.metrics, target, &text, None).await?;
                schedule_service_cleanup(bot, ctx, chat, sent.id).await;
            }
        }
        other => tracing::warn!("unknown callback action: {other}"),
    }
    Ok(())
}

async fn handle_deleted_topic_fallback(
    bot: &TgBot,
    ctx: &Arc<BotContext>,
    delivery_id: &str,
    chat_id: i64,
    res: &WindowResolution,
    start_part: u32,
) {
    let storage = &ctx.coordinator.storage;
    let general = ChatTarget::from_db(chat_id, None);
    let _ = storage.set_campaign_thread_id(&res.campaign_id, None).await;
    let _ = send_plain(
        bot,
        &ctx.metrics,
        general,
        "Топик, в котором шла игра, был удален. Партия перенесена в основной чат (перенести в другой топик можно командой /topic).",
    )
    .await;
    match send_resolution_parts(bot, general, ctx, Some(delivery_id), res, start_part).await {
        Ok(()) => {
            let _ = storage.mark_delivery_succeeded(delivery_id, now_ms()).await;
        }
        Err(fallback_err) => {
            tracing::warn!(
                chat_id = redact_chat_id_for_log(chat_id),
                campaign_id = %res.campaign_id.0,
                delivery_id = %delivery_id,
                error = %fallback_err,
                "fallback delivery to General after deleted topic failed; freezing campaign"
            );
            let _ = storage
                .close_open_windows_for_campaign(&res.campaign_id)
                .await;
            let _ = storage.mark_delivery_dead(delivery_id).await;
        }
    }
}

async fn deliver_resolution_with_outbox(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &Arc<BotContext>,
    res: &WindowResolution,
) {
    let now = now_ms();
    let storage = &ctx.coordinator.storage;
    let delivery_id = if let Some(existing_id) = res.outbox_delivery_id.as_deref() {
        existing_id.to_owned()
    } else {
        let payload_json = match serde_json::to_value(res) {
            Ok(val) => val,
            Err(err) => {
                tracing::warn!(window_id = %res.window_id.0, "serialize resolution for outbox: {err}");
                let _ = send_resolution_parts(bot, target, ctx, None, res, 0).await;
                return;
            }
        };
        let delivery = PendingDelivery {
            id: res.window_id.0.clone(),
            campaign_id: res.campaign_id.clone(),
            chat_id: target.chat_id.0,
            thread_id: target.thread_id_i32(),
            payload_json,
            attempts: 0,
            // Lease the row so deadline_sweeper cannot race with this in-flight delivery.
            next_attempt_at_ms: now.saturating_add(DELIVERY_CLAIM_LEASE_MS),
            sent_parts: 0,
        };
        if let Err(err) = storage.enqueue_pending_delivery(&delivery).await {
            tracing::warn!(window_id = %res.window_id.0, "enqueue_pending_delivery: {err}");
        }
        delivery.id
    };

    match send_resolution_parts(bot, target, ctx, Some(&delivery_id), res, 0).await {
        Ok(()) => {
            if let Err(err) = storage
                .mark_delivery_succeeded(&delivery_id, now_ms())
                .await
            {
                tracing::warn!(window_id = %res.window_id.0, "mark_delivery_succeeded: {err}");
            }
        }
        Err(err) => {
            if is_chat_gone(&err) {
                tracing::warn!(
                    chat_id = redact_chat_id_for_log(target.chat_id.0),
                    window_id = %res.window_id.0,
                    "chat gone during delivery, marking chat left: {err}"
                );
                let _ = storage.mark_chat_left(target.chat_id.0).await;
                let _ = storage.mark_delivery_dead(&delivery_id).await;
            } else if is_topic_deleted(&err) {
                tracing::warn!(
                    chat_id = redact_chat_id_for_log(target.chat_id.0),
                    campaign_id = %res.campaign_id.0,
                    window_id = %res.window_id.0,
                    "topic deleted during delivery, falling back to General: {err}"
                );
                handle_deleted_topic_fallback(bot, ctx, &delivery_id, target.chat_id.0, res, 0)
                    .await;
            } else {
                if is_topic_closed(&err) {
                    tracing::warn!(
                        chat_id = redact_chat_id_for_log(target.chat_id.0),
                        window_id = %res.window_id.0,
                        "topic temporarily closed during delivery, queued for retry: {err}"
                    );
                } else {
                    tracing::warn!(
                        chat_id = redact_chat_id_for_log(target.chat_id.0),
                        window_id = %res.window_id.0,
                        "resolution delivery failed, queued for retry: {err}"
                    );
                }
                let next_at = now_ms().saturating_add(delivery_retry_delay_ms(0));
                if let Err(mark_err) = storage.mark_delivery_failed(&delivery_id, next_at).await {
                    tracing::warn!(window_id = %res.window_id.0, "mark_delivery_failed: {mark_err}");
                }
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn retry_pending_deliveries(bot: &TgBot, ctx: &Arc<BotContext>, now: u64) {
    let storage = &ctx.coordinator.storage;
    let due = match storage
        .claim_due_deliveries(now, DELIVERY_CLAIM_LEASE_MS, MAX_DELIVERY_ATTEMPTS, 20)
        .await
    {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!("claim_due_deliveries: {err}");
            return;
        }
    };
    for delivery in due {
        let Ok(res) = serde_json::from_value::<WindowResolution>(delivery.payload_json) else {
            tracing::error!(
                chat_id = redact_chat_id_for_log(delivery.chat_id),
                delivery_id = %delivery.id,
                "marking corrupt pending delivery dead"
            );
            let _ = storage.mark_delivery_dead(&delivery.id).await;
            maybe_notify_admin_dead_outbox(
                bot,
                ctx,
                &delivery.id,
                delivery.chat_id,
                "corrupt pending_deliveries payload_json",
            )
            .await;
            continue;
        };
        let target = ChatTarget::from_db(delivery.chat_id, delivery.thread_id);
        match send_resolution_parts(
            bot,
            target,
            ctx,
            Some(&delivery.id),
            &res,
            delivery.sent_parts,
        )
        .await
        {
            Ok(()) => {
                if let Err(err) = storage
                    .mark_delivery_succeeded(&delivery.id, now_ms())
                    .await
                {
                    tracing::warn!(delivery_id = %delivery.id, "mark_delivery_succeeded: {err}");
                }
                tracing::info!(
                    chat_id = redact_chat_id_for_log(delivery.chat_id),
                    delivery_id = %delivery.id,
                    attempts = delivery.attempts + 1,
                    "delivered queued resolution from outbox"
                );
            }
            Err(err) => {
                if is_chat_gone(&err) {
                    tracing::warn!(
                        chat_id = redact_chat_id_for_log(delivery.chat_id),
                        delivery_id = %delivery.id,
                        "chat gone during outbox retry, marking chat left: {err}"
                    );
                    let _ = storage.mark_chat_left(delivery.chat_id).await;
                    let _ = storage.mark_delivery_dead(&delivery.id).await;
                } else if is_topic_deleted(&err) {
                    tracing::warn!(
                        chat_id = redact_chat_id_for_log(delivery.chat_id),
                        campaign_id = %delivery.campaign_id.0,
                        delivery_id = %delivery.id,
                        "topic deleted during outbox retry, falling back to General: {err}"
                    );
                    handle_deleted_topic_fallback(
                        bot,
                        ctx,
                        &delivery.id,
                        delivery.chat_id,
                        &res,
                        delivery.sent_parts,
                    )
                    .await;
                } else if delivery.attempts + 1 >= MAX_DELIVERY_ATTEMPTS {
                    let err_str = err.to_string();
                    tracing::error!(
                        chat_id = redact_chat_id_for_log(delivery.chat_id),
                        delivery_id = %delivery.id,
                        attempts = delivery.attempts + 1,
                        "outbox retries exhausted; moving delivery to dead-letter: {err_str}"
                    );
                    let _ = storage.mark_delivery_dead(&delivery.id).await;
                    maybe_notify_admin_dead_outbox(
                        bot,
                        ctx,
                        &delivery.id,
                        delivery.chat_id,
                        &err_str,
                    )
                    .await;
                } else {
                    let next_at =
                        now_ms().saturating_add(delivery_retry_delay_ms(delivery.attempts));
                    if let Err(mark_err) = storage.mark_delivery_failed(&delivery.id, next_at).await
                    {
                        tracing::warn!(delivery_id = %delivery.id, "mark_delivery_failed: {mark_err}");
                    }
                    tracing::warn!(
                        chat_id = redact_chat_id_for_log(delivery.chat_id),
                        delivery_id = %delivery.id,
                        attempts = delivery.attempts + 1,
                        "outbox retry failed: {err}"
                    );
                }
            }
        }
    }
}

fn has_waiting_players(window: &ActionWindow) -> bool {
    match window.kind {
        WindowKind::Action => window.slots.values().any(|s| {
            matches!(
                s,
                PlayerSlotState::Pending | PlayerSlotState::ActionRecorded { ready: false, .. }
            )
        }),
        WindowKind::Vote => window.slots.iter().any(|(u, s)| {
            !matches!(s, PlayerSlotState::Paused { .. })
                && window
                    .vote
                    .as_ref()
                    .is_none_or(|v| !v.votes.contains_key(u))
        }),
    }
}

async fn send_deadline_reminders(bot: &TgBot, ctx: &Arc<BotContext>, now: u64) {
    let storage = &ctx.coordinator.storage;
    let windows = match storage
        .list_windows_needing_reminder(now, REMINDER_HORIZON_MS)
        .await
    {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!("list_windows_needing_reminder: {err}");
            return;
        }
    };
    for window in windows {
        let Ok(Some(campaign)) = storage.get_campaign(&window.campaign_id).await else {
            continue;
        };
        if !has_waiting_players(&window) {
            let _ = storage
                .mark_window_reminded(&window.campaign_id, &window.id)
                .await;
            continue;
        }
        let is_private = campaign.telegram_chat_id > 0;
        let names = load_player_names(ctx, &campaign.id).await;
        let waiting = format_waiting_summary(&window, &names, !is_private);
        if waiting.is_empty() {
            let _ = storage
                .mark_window_reminded(&window.campaign_id, &window.id)
                .await;
            continue;
        }
        // Atomically flip `reminded_before_deadline` without overwriting concurrent slot updates.
        match storage
            .mark_window_reminded(&window.campaign_id, &window.id)
            .await
        {
            Ok(true) => {}
            Ok(false) | Err(_) => continue,
        }
        let target = ChatTarget::from_db(campaign.telegram_chat_id, campaign.telegram_thread_id);
        let text = format!(
            "<b>Напоминание о ходе ({}):</b> осталось {}.\n{waiting}",
            kind_label(window.kind),
            fmt_remaining(window.deadline_ms, now),
        );
        match send_text_html(bot, &ctx.metrics, target, &text, None).await {
            Ok(sent) => {
                schedule_service_cleanup(bot, ctx, target.chat_id, sent.id).await;
            }
            Err(teloxide::RequestError::MigrateToChatId(new_id)) => {
                let _ = storage
                    .migrate_chat(campaign.telegram_chat_id, new_id.0)
                    .await;
                let migrated_target = ChatTarget::from_db(new_id.0, campaign.telegram_thread_id);
                if let Ok(sent) =
                    send_text_html(bot, &ctx.metrics, migrated_target, &text, None).await
                {
                    schedule_service_cleanup(bot, ctx, migrated_target.chat_id, sent.id).await;
                }
            }
            Err(err) if is_chat_gone(&err) => {
                let _ = storage.mark_chat_left(campaign.telegram_chat_id).await;
            }
            Err(err) => {
                tracing::debug!(
                    chat_id = redact_chat_id_for_log(campaign.telegram_chat_id),
                    error = %err,
                    "failed to send deadline reminder"
                );
            }
        }
    }
}

async fn deadline_sweeper(bot: TgBot, ctx: Arc<BotContext>, cancel: CancellationToken) {
    let mut ticker = tokio::time::interval(tokio::time::Duration::from_millis(SWEEP_INTERVAL_MS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                tracing::info!("deadline_sweeper received shutdown signal");
                return;
            }
            _ = ticker.tick() => {}
        }
        let t0 = Instant::now();
        let now = now_ms();
        ctx.metrics.record_sweeper_heartbeat();
        let storage = &ctx.coordinator.storage;
        if let Ok(pruned) = storage.prune_expired_callbacks(now).await
            && pruned > 0
        {
            tracing::debug!("pruned ui callbacks: {pruned}");
        }
        let _ = storage
            .prune_delivered_outbox(now.saturating_sub(OUTBOX_TOMBSTONE_TTL_MS))
            .await;
        retry_pending_deliveries(&bot, &ctx, now).await;

        // Resolve expired windows BEFORE sending reminders so expired turns don't get a "0m left" ping.
        let t_sweep = Instant::now();
        match ctx.coordinator.sweep_expired_windows(now).await {
            Ok(resolutions) if !resolutions.is_empty() => {
                let count = f64::from(u32::try_from(resolutions.len()).unwrap_or(1).max(1));
                let per_window_secs = t_sweep.elapsed().as_secs_f64() / count;
                for res in &resolutions {
                    ctx.metrics.record_sweeper_heartbeat();
                    ctx.metrics.record_turn_resolution(per_window_secs);
                    let Ok(Some(campaign)) = storage.get_campaign(&res.campaign_id).await else {
                        continue;
                    };
                    let span = tracing::info_span!(
                        "sweeper.deliver",
                        chat_id = redact_chat_id_for_log(campaign.telegram_chat_id),
                        campaign_id = %campaign.id.0,
                        window_id = %res.window_id.0,
                    );
                    async {
                        ctx.metrics.record_window_closed(WindowCloseLabel::Timeout);
                        log_biz_event(
                            "window_closed_timeout",
                            campaign.telegram_chat_id,
                            None,
                            Some(&campaign.id.0),
                            "sweeper resolved",
                        );
                        deliver_resolution_with_outbox(
                            &bot,
                            ChatTarget::from_db(
                                campaign.telegram_chat_id,
                                campaign.telegram_thread_id,
                            ),
                            &ctx,
                            res,
                        )
                        .await;
                    }
                    .instrument(span)
                    .await;
                }
            }
            Ok(_) => {}
            Err(err) => {
                if err.is_billing_exhausted() {
                    maybe_notify_admin_billing_exhausted(
                        &bot,
                        &ctx,
                        ChatTarget::from_db(0, None),
                        &err.to_string(),
                    )
                    .await;
                }
                tracing::warn!("sweep_expired_windows: {err}");
            }
        }

        send_deadline_reminders(&bot, &ctx, now_ms()).await;
        ctx.metrics.record_sweeper_tick(t0.elapsed().as_secs_f64());
    }
}

pub fn handle_my_chat_member(
    bot: TgBot,
    update: ChatMemberUpdated,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(handle_my_chat_member_inner(bot, update, ctx))
}

#[tracing::instrument(skip_all, fields(chat_id = redact_chat_id_for_log(update.chat.id.0)))]
async fn handle_my_chat_member_inner(
    bot: TgBot,
    update: ChatMemberUpdated,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let was_present = update.old_chat_member.is_present();
    let is_present = update.new_chat_member.is_present();
    let (chat_type_lbl, chat_type_str, chat_title) = chat_meta(&update.chat);
    let now = now_ms();
    ctx.metrics
        .record_update(UpdateKind::MyChatMember, chat_type_lbl.clone());

    if !was_present && is_present {
        ctx.metrics
            .record_membership(MembershipEventLabel::Added, chat_type_lbl);
        let _ = ctx
            .coordinator
            .storage
            .upsert_bot_chat(update.chat.id.0, chat_type_str, chat_title, "active", now)
            .await;
        let _ = ctx
            .coordinator
            .storage
            .mark_chat_changelog_announced(update.chat.id.0, CURRENT_VERSION)
            .await;
        log_biz_event(
            "bot_added_to_chat",
            update.chat.id.0,
            chat_title,
            None,
            chat_type_str,
        );
        // Only send the group welcome message when added to a group or supergroup (never DM/channel).
        if (update.chat.is_group() || update.chat.is_supergroup())
            && let Err(err) = send_text_html(
                &bot,
                &ctx.metrics,
                ChatTarget::from_db(update.chat.id.0, None),
                GROUP_JOIN_WELCOME,
                Some(welcome_keyboard(ctx.donate_url.as_deref())),
            )
            .await
        {
            tracing::debug!(
                chat_id = redact_chat_id_for_log(update.chat.id.0),
                error = %err,
                "could not post group-join welcome (e.g. locked General topic)"
            );
        }
    } else if was_present && !is_present {
        ctx.metrics
            .record_membership(MembershipEventLabel::Removed, chat_type_lbl);
        let _ = ctx
            .coordinator
            .storage
            .upsert_bot_chat(update.chat.id.0, chat_type_str, chat_title, "left", now)
            .await;
        let _ = ctx
            .coordinator
            .storage
            .mark_chat_left(update.chat.id.0)
            .await;
        log_biz_event(
            "bot_removed_from_chat",
            update.chat.id.0,
            chat_title,
            None,
            chat_type_str,
        );
    }
    Ok(())
}

async fn register_scoped_commands(bot: &TgBot, metrics: &Metrics) {
    let all = Command::bot_commands();
    let private_cmds: Vec<BotCommand> = all
        .iter()
        .filter(|c| {
            !matches!(
                c.command.as_str(),
                "/topic" | "/cleanup" | "/changelog_post"
            )
        })
        .cloned()
        .collect();
    let group_cmds: Vec<BotCommand> = all
        .iter()
        .filter(|c| !matches!(c.command.as_str(), "/cleanup" | "/changelog_post"))
        .cloned()
        .collect();

    for (scope, cmds) in [
        (BotCommandScope::AllPrivateChats, private_cmds),
        (BotCommandScope::AllGroupChats, group_cmds),
        (BotCommandScope::AllChatAdministrators, all),
    ] {
        crate::v012::register_commands_ephemeral_fallback(bot, metrics, scope, cmds).await;
    }
}

async fn handle_pre_checkout_query(
    bot: TgBot,
    q: teloxide::types::PreCheckoutQuery,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    crate::v012::handle_pre_checkout_query_impl(bot, q, ctx.monetization.stars_payments_enabled)
        .await
}

fn handle_successful_payment(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ResponseResult<()>> + Send>> {
    Box::pin(async move {
        crate::v012::handle_successful_payment_impl(
            &bot,
            &ctx.metrics,
            &ctx.coordinator.storage,
            &msg,
            now_ms(),
        )
        .await
    })
}

pub async fn run_polling(bot: TgBot, ctx: Arc<BotContext>, cancel: CancellationToken) {
    match observe_tg(&ctx.metrics, "getMe", bot.get_me().send()).await {
        Ok(me) => {
            ctx.set_bot_id(me.id);
            ctx.set_bot_username(me.username().to_owned());
            tracing::info!(bot_id = me.id.0, username = ?me.username(), "authenticated Telegram bot");
        }
        Err(err) => {
            tracing::warn!("get_me failed on startup: {err}");
        }
    }

    register_scoped_commands(&bot, &ctx.metrics).await;
    let sweeper_handle = tokio::spawn(deadline_sweeper(bot.clone(), ctx.clone(), cancel.clone()));
    let announce_handle = tokio::spawn(announce_current_release(
        bot.clone(),
        ctx.coordinator.storage.clone(),
        ctx.metrics.clone(),
        cancel.clone(),
    ));

    let handler = dptree::entry()
        .branch(Update::filter_pre_checkout_query().endpoint(handle_pre_checkout_query))
        .branch(
            Update::filter_message()
                .filter(|msg: Message| msg.successful_payment().is_some())
                .endpoint(handle_successful_payment),
        )
        .branch(Update::filter_my_chat_member().endpoint(handle_my_chat_member))
        .branch(
            Update::filter_message()
                .filter(|msg: Message| {
                    msg.migrate_to_chat_id().is_some() || msg.migrate_from_chat_id().is_some()
                })
                .endpoint(handle_chat_migration),
        )
        .branch(
            Update::filter_message()
                .filter_command::<Command>()
                .endpoint(handle_command),
        )
        .branch(Update::filter_message().endpoint(handle_reply_action))
        .branch(Update::filter_edited_message().endpoint(handle_edited_action))
        .branch(Update::filter_callback_query().endpoint(handle_callback));

    let mut dispatcher = Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![ctx.clone()])
        .build();
    let shutdown_token = dispatcher.shutdown_token();
    let cancel_watch = cancel.clone();
    tokio::spawn(async move {
        cancel_watch.cancelled().await;
        tracing::info!("shutting down Telegram dispatcher");
        if let Ok(fut) = shutdown_token.shutdown() {
            let _ = tokio::time::timeout(Duration::from_secs(15), fut).await;
        }
    });

    if cancel.is_cancelled() {
        tracing::info!("shutdown requested before Telegram dispatcher started");
    } else {
        dispatcher.dispatch().await;
    }
    ctx.tasks.close_and_wait(Duration::from_secs(15)).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), sweeper_handle).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), announce_handle).await;
}

fn scene_map(scenario: &ScenarioGraph, scene_id: Option<String>) -> Result<GridMap, String> {
    let Some(scene) = scene_id.and_then(|id| scenario.scenes.get(&SceneId(id))) else {
        return Err("Не удалось определить текущую сцену. Карта недоступна.".to_owned());
    };

    match (scenario.id.as_str(), scene.id.0.as_str()) {
        ("ashen-dawn", "tavern") => Ok(GridMap::starter_tavern_plan()),
        _ => Err("Для текущей сцены карта не подготовлена.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_facing_copy_has_no_yo_or_em_dash() {
        for text in [
            WELCOME_GROUP,
            WELCOME_PRIVATE,
            GROUP_JOIN_WELCOME,
            RULES_GUIDE,
        ] {
            assert!(!text.contains('ё'), "found 'ё' in copy: {text}");
            assert!(!text.contains('Ё'), "found 'Ё' in copy: {text}");
            assert!(!text.contains('—'), "found '—' in copy: {text}");
        }
        for quip in GENERATION_PROGRESS_QUIPS {
            assert!(!quip.contains('ё'));
            assert!(!quip.contains('—'));
        }
    }

    #[test]
    fn scene_map_shows_only_the_current_scene() {
        let scenario = dnd_domain::scenario::starter_oneshot_ashen_dawn();
        let map = scene_map(&scenario, Some("tavern".to_owned())).unwrap();
        assert_eq!((map.width, map.height), (12, 10));
        assert_eq!(map.tokens(), []);

        for id in ["west-arch", "ambush", "negotiation", "finale"] {
            let msg = scene_map(&scenario, Some(id.to_owned())).unwrap_err();
            assert_eq!(msg, "Для текущей сцены карта не подготовлена.");
            assert!(!msg.contains("Засада"));
        }
        for id in [None, Some("unknown".to_owned())] {
            assert_eq!(
                scene_map(&scenario, id).unwrap_err(),
                "Не удалось определить текущую сцену. Карта недоступна.",
            );
        }
    }

    #[test]
    fn escape_html_escapes_required_chars() {
        assert_eq!(escape_html("a & b < c > d"), "a &amp; b &lt; c &gt; d");
    }

    #[test]
    fn format_hero_card_renders_class_conditions_stats_and_inventory() {
        let mut sheet = dnd_rules::pregens::build_pregen(
            PregenArchetype::Rogue,
            dnd_domain::model::CharacterId("c-1".into()),
            CampaignId("camp-1".into()),
            UserId(1),
        );
        sheet.conditions.push(Condition::Poisoned);
        let card = format_hero_card(&sheet);
        assert!(card.starts_with("<b>Герой: "));
        assert!(card.contains("Плут, ур. "));
        assert!(card.contains("отравлен"));
        assert!(card.contains("HP "));
        assert!(card.contains("AC "));
        assert!(card.contains("СИЛ "));
        assert!(card.contains("ХАР "));
        assert!(card.contains("Снаряжение: "));
        assert!(!card.contains('ё'));
        assert!(!card.contains('—'));
    }

    #[test]
    fn chunk_respects_utf16_limit_and_preserves_html_tags() {
        let emoji_text = "🎲".repeat(12); // 24 UTF-16 units
        for chunk in chunk_message(&emoji_text, 10) {
            assert!(utf16_len(&chunk) <= 10);
        }
        assert_eq!(chunk_message("", 5), Vec::<String>::new());

        let md = format!(
            "**Важный абзац** {}\n\n*Второй абзац* {}",
            "слово ".repeat(400),
            "текст ".repeat(400)
        );
        let chunks = render_dm_html_chunks(&md, 1000);
        assert!(chunks.len() >= 2);
        for chunk in chunks {
            assert!(utf16_len(&chunk) <= 1000);
            assert_eq!(chunk.matches("<b>").count(), chunk.matches("</b>").count());
            assert_eq!(chunk.matches("<i>").count(), chunk.matches("</i>").count());
        }
    }

    #[test]
    fn render_dm_html_converts_markdown_and_escapes_html() {
        assert_eq!(
            render_dm_html("<script>alert(1)</script>"),
            "&lt;script&gt;alert(1)&lt;/script&gt;"
        );
        assert_eq!(
            render_dm_html("***\n**Эпилог**\n*Так завершается история.*"),
            "\n<b>Эпилог</b>\n<i>Так завершается история.</i>"
        );
        assert_eq!(
            render_dm_html("* пункт списка и `1d20+3` с **кодом**"),
            "* пункт списка и <code>1d20+3</code> с <b>кодом</b>"
        );
        assert_eq!(
            render_dm_html("незакрытый **жирный и *курсив"),
            "незакрытый **жирный и *курсив"
        );
    }

    #[test]
    fn render_dm_html_converts_heading_lines_to_bold() {
        assert_eq!(render_dm_html("### Эпилог"), "<b>Эпилог</b>");
        assert_eq!(
            render_dm_html("# Итог\n## Партия\n### Эпилог & финал"),
            "<b>Итог</b>\n<b>Партия</b>\n<b>Эпилог &amp; финал</b>"
        );
        assert_eq!(
            render_dm_html("## **Важное** заголовок"),
            "<b>Важное заголовок</b>"
        );
    }

    #[test]
    fn transition_has_one_action_invitation_and_uses_rendered_player_intro() {
        let next = ActionWindow {
            id: WindowId("next".into()),
            campaign_id: CampaignId("campaign".into()),
            scene_id: "ambush".into(),
            kind: WindowKind::Action,
            status: dnd_domain::window::WindowStatus::Open,
            opens_at_ms: 1_000,
            deadline_ms: 2_000,
            version: 1,
            scoreboard_message_id: None,
            slots: std::collections::BTreeMap::new(),
            vote: None,
            closing_started_at_ms: None,
            resolve_attempts: 0,
            next_retry_at_ms: None,
            reminded_before_deadline: false,
        };
        let mut result = WindowResolution {
            window_id: WindowId("closed".into()),
            campaign_id: CampaignId("campaign".into()),
            narration: "Вы сворачиваете под арку.\n**Что делаете?**".into(),
            roll_summaries: Vec::new(),
            next_scene_id: next.scene_id.clone(),
            next_window: Some(next),
            is_campaign_finished: false,
            state_changes: Vec::new(),
            next_scene_intro: Some("Впереди **ниша** & лестница.".into()),
            summary: None,
            outbox_delivery_id: None,
            delivered_secrets: Vec::new(),
            leveled_up_users: Vec::new(),
            advanced_to_act: None,
            turn_record_id: None,
            next_scene_kind: None,
            urgent_combat: false,
            nearest_counter: None,
        };
        let text = format_resolution(&result);
        assert!(text.contains("Вы сворачиваете под арку.\n\nВпереди <b>ниша</b> &amp; лестница."));
        assert!(text.contains("<b>Итог хода</b>"));
        assert!(!text.contains("Итог окна"));
        assert_eq!(text.matches("Что делаете?").count(), 1);
        assert!(!text.contains("Засада"));

        result.next_window.as_mut().unwrap().kind = WindowKind::Vote;
        assert!(!format_resolution(&result).contains("Что делаете?"));

        result.next_window = None;
        result.next_scene_intro = None;
        result.is_campaign_finished = true;
        assert!(!format_resolution(&result).contains("Что делаете?"));
    }

    #[test]
    fn action_invitation_cleanup_keeps_npc_dialogue() {
        let line = "Дозорный спрашивает: «Что делаете?»";
        assert_eq!(without_turn_invitation(line), line);
        assert_eq!(
            without_turn_invitation("Дозорный опускает копье. Что делаешь?"),
            "Дозорный опускает копье.",
        );
    }

    #[test]
    fn format_scoreboard_and_waiting_summary_for_vote_window() {
        let names = HashMap::from([
            (UserId(1), "Торин".to_string()),
            (UserId(2), "Лира".to_string()),
            (UserId(3), "Бран".to_string()),
        ]);
        let window = ActionWindow {
            id: WindowId("w-vote".into()),
            campaign_id: CampaignId("c1".into()),
            scene_id: "crossroads".into(),
            kind: WindowKind::Vote,
            status: WindowStatus::Open,
            opens_at_ms: 1_000,
            deadline_ms: 2_000,
            version: 1,
            scoreboard_message_id: None,
            slots: std::collections::BTreeMap::from([
                (UserId(1), PlayerSlotState::Pending),
                (UserId(2), PlayerSlotState::Pending),
                (UserId(3), PlayerSlotState::Paused { missed_streak: 2 }),
            ]),
            vote: Some(dnd_domain::window::VoteWindowState {
                prompt: "Куда идти?".into(),
                options: vec![
                    dnd_domain::window::VoteOption {
                        id: "bridge".into(),
                        label: "Мост".into(),
                    },
                    dnd_domain::window::VoteOption {
                        id: "alley".into(),
                        label: "Переулок".into(),
                    },
                ],
                votes: std::collections::BTreeMap::from([(UserId(1), "bridge".to_string())]),
                tie_breaker: dnd_domain::window::TieBreaker::CaptainThenRandom,
                extended_once: false,
                resolved_winner: None,
            }),
            closing_started_at_ms: None,
            resolve_attempts: 0,
            next_retry_at_ms: None,
            reminded_before_deadline: false,
        };

        let board = format_scoreboard(&window, &names);
        assert!(board.contains("Торин: проголосовал: Мост"));
        assert!(board.contains("Лира: ждем голос"));
        assert!(board.contains("Бран: на паузе (пропущено: 2)"));
        assert!(board.contains("время вышло"));

        let waiting_plain = format_waiting_summary(&window, &names, false);
        assert_eq!(
            waiting_plain,
            "Проголосовали: Торин · Ждем: Лира · На паузе: Бран"
        );
        let waiting_ping = format_waiting_summary(&window, &names, true);
        assert!(waiting_ping.contains("<a href=\"tg://user?id=2\">Лира</a>"));
    }

    #[test]
    fn format_waiting_summary_for_multiplayer_action_window() {
        let names = HashMap::from([
            (UserId(1), "Торин".to_string()),
            (UserId(2), "Лира".to_string()),
            (UserId(3), "Бран".to_string()),
        ]);
        let window = ActionWindow {
            id: WindowId("w-act".into()),
            campaign_id: CampaignId("c1".into()),
            scene_id: "tavern".into(),
            kind: WindowKind::Action,
            status: WindowStatus::Open,
            opens_at_ms: 1_000,
            deadline_ms: 2_000,
            version: 1,
            scoreboard_message_id: None,
            slots: std::collections::BTreeMap::from([
                (
                    UserId(1),
                    PlayerSlotState::ActionRecorded {
                        text: "Осматриваю зал".into(),
                        source_message_id: 1,
                        action_rev: 1,
                        stakes_message_id: None,
                        stakes: None,
                        confirmed: true,
                        locked_roll: None,
                        ready: true,
                    },
                ),
                (
                    UserId(2),
                    PlayerSlotState::ActionRecorded {
                        text: "Слушаю у двери".into(),
                        source_message_id: 2,
                        action_rev: 1,
                        stakes_message_id: None,
                        stakes: None,
                        confirmed: false,
                        locked_roll: None,
                        ready: false,
                    },
                ),
                (UserId(3), PlayerSlotState::Pending),
            ]),
            vote: None,
            closing_started_at_ms: None,
            resolve_attempts: 0,
            next_retry_at_ms: None,
            reminded_before_deadline: false,
        };

        let waiting = format_waiting_summary(&window, &names, false);
        assert_eq!(waiting, "Готовы: Торин · Ждем: Лира, Бран");
    }

    #[test]
    fn parse_join_archetype_recognizes_ru_and_en() {
        assert_eq!(parse_join_archetype("воин"), Some(PregenArchetype::Fighter));
        assert_eq!(parse_join_archetype("Маг"), Some(PregenArchetype::Wizard));
        assert_eq!(parse_join_archetype("rogue"), Some(PregenArchetype::Rogue));
        assert_eq!(parse_join_archetype("жрец"), Some(PregenArchetype::Cleric));
        assert_eq!(parse_join_archetype("бард"), None);
    }

    #[test]
    fn sanitize_donate_url_allows_only_http_and_https() {
        assert_eq!(
            sanitize_donate_url(Some(" https://boosty.to/ironscribe ".into())),
            Some("https://boosty.to/ironscribe".into())
        );
        assert_eq!(
            sanitize_donate_url(Some("javascript:alert(1)".into())),
            None
        );
        assert_eq!(sanitize_donate_url(Some("   ".into())), None);
        assert_eq!(sanitize_donate_url(None), None);
    }

    #[test]
    fn format_billing_exhausted_html_includes_escaped_donate_link() {
        let with_link =
            format_billing_exhausted_html(Some("https://example.com/pay?a=1&b=2"), true);
        assert!(with_link.contains("закончились средства"));
        assert!(with_link.contains("https://example.com/pay?a=1&amp;b=2"));

        let without_link_alert = format_billing_exhausted_html(None, true);
        assert!(without_link_alert.contains("администратор уже уведомлен"));

        let without_link_no_alert = format_billing_exhausted_html(None, false);
        assert!(!without_link_no_alert.contains("администратор уже уведомлен"));
    }

    #[test]
    fn nested_italic_bold_and_empty_rule_chunks_stay_valid_html() {
        assert_eq!(
            render_dm_html("*очень **важная** деталь*"),
            "<i>очень <b>важная</b> деталь</i>"
        );
        // Standalone horizontal rule must not produce an empty Telegram message chunk.
        assert_eq!(render_dm_html_chunks("---\n***", 100), Vec::<String>::new());
        // Heavy escaping (`&` -> `&amp;`) must still respect max_utf16 and never tear tags.
        let escaped_heavy = format!("**{}**", "&".repeat(60));
        let chunks = render_dm_html_chunks(&escaped_heavy, 80);
        assert_ne!(chunks.len(), 0);
        for chunk in &chunks {
            assert!(utf16_len(chunk) <= 80, "oversized chunk: {chunk}");
            assert_ne!(chunk.trim(), "");
            assert_eq!(chunk.matches("<b>").count(), chunk.matches("</b>").count());
        }
    }

    #[test]
    fn format_generation_progress_rotates_clean_quips() {
        let first = format_generation_progress(0, 0);
        let second = format_generation_progress(1, 0);
        assert!(first.contains("Генерирую новое приключение..."));
        assert_ne!(first, second);
    }

    #[test]
    fn command_names_match_telegram_spec() {
        let names: Vec<String> = Command::bot_commands()
            .into_iter()
            .map(|c| c.command)
            .collect();
        for expected in [
            "/paysupport",
            "/terms",
            "/donate",
            "/byok",
            "/refund",
            "/rest",
            "/tags",
            "/brief",
        ] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing command {expected} in {names:?}"
            );
        }
        assert!(
            !names.iter().any(|n| n == "/pay_support"),
            "unexpected snake_case /pay_support in {names:?}"
        );
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn dptree_endpoint_futures_are_heap_boxed() {
        // Unboxed inner async fn futures must stay <= 64 KiB so debug builds never overflow worker stacks.
        const MAX_INNER_FUTURE_BYTES: usize = 65_536;
        fn size_of_future3<A, B, C, Fut>(_: fn(A, B, C) -> Fut) -> usize {
            std::mem::size_of::<Fut>()
        }
        fn size_of_future4<A, B, C, D, Fut>(_: fn(A, B, C, D) -> Fut) -> usize {
            std::mem::size_of::<Fut>()
        }
        fn size_of_future5<A, B, C, D, E, Fut>(_: fn(A, B, C, D, E) -> Fut) -> usize {
            std::mem::size_of::<Fut>()
        }
        fn size_of_future6<A, B, C, D, E, F, Fut>(_: fn(A, B, C, D, E, F) -> Fut) -> usize {
            std::mem::size_of::<Fut>()
        }
        fn size_of_future10<A, B, C, D, E, F, G, H, I, J, Fut>(
            _: fn(A, B, C, D, E, F, G, H, I, J) -> Fut,
        ) -> usize {
            std::mem::size_of::<Fut>()
        }

        // Outer dptree endpoints must remain boxed pointers.
        assert!(size_of_future4(handle_command) <= 32);
        assert!(size_of_future3(handle_callback) <= 32);
        assert!(size_of_future3(handle_reply_action) <= 32);
        assert!(size_of_future3(handle_edited_action) <= 32);

        let checks = [
            (
                "handle_command_inner",
                size_of_future4(handle_command_inner),
            ),
            (
                "cmd_info_and_settings",
                size_of_future3(cmd_info_and_settings),
            ),
            ("cmd_new_oneshot", size_of_future3(cmd_new_oneshot)),
            (
                "cmd_monetization_and_tags",
                size_of_future3(cmd_monetization_and_tags),
            ),
            ("cmd_campaign_party", size_of_future4(cmd_campaign_party)),
            ("cmd_campaign_views", size_of_future4(cmd_campaign_views)),
            (
                "handle_callback_inner",
                size_of_future3(handle_callback_inner),
            ),
            (
                "handle_v012_callback",
                size_of_future5(handle_v012_callback),
            ),
            (
                "handle_ui_token_callback",
                size_of_future6(handle_ui_token_callback),
            ),
            ("handle_action_inner", size_of_future4(handle_action_inner)),
            (
                "handle_byok_command",
                size_of_future10(crate::v012::handle_byok_command),
            ),
        ];
        for (name, bytes) in checks {
            assert!(
                bytes <= MAX_INNER_FUTURE_BYTES,
                "unboxed async fn `{name}` future too large: {bytes} bytes (limit {MAX_INNER_FUTURE_BYTES})"
            );
        }
    }

    #[test]
    fn v012_callback_alert_preserves_user_reason_and_sanitizes_internal_errors() {
        assert_eq!(
            v012_callback_alert(&EngineError::InvalidToolArgs(
                "на следующий бросок уже действует преимущество".into(),
            )),
            "На следующий бросок уже действует преимущество"
        );
        assert_eq!(
            v012_callback_alert(&EngineError::NotMember),
            "Вы еще не в партии. Нажмите кнопку героя или введите /join."
        );
        let llm_msg = v012_callback_alert(&EngineError::Llm(
            dnd_ai::provider::LlmError::InvalidResponse("secret stack trace".into()),
        ));
        assert!(!llm_msg.contains("secret stack trace"));
        assert!(llm_msg.contains("ИИ-мастер"));
        let storage_msg = v012_callback_alert(&EngineError::Storage(
            dnd_storage::StorageError::VersionConflict {
                campaign_id: "internal-row-id".into(),
                stored: 2,
                attempted: 1,
            },
        ));
        assert!(!storage_msg.contains("internal-row-id"));
    }
}
