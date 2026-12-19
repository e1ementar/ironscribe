//! Telegram adapter for Ironscribe v2: commands, reply-to-scene actions,
//! short-token inline callbacks, deadline sweeper, and long-polling runner.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cleanup::{
    CleanupTracker, EPHEMERAL_ERROR_SECS, clear_inline_buttons, format_cleanup_duration,
    parse_cleanup_arg, set_disabled_result_button,
};
use crate::releases::{CURRENT_VERSION, announce_current_release, format_recent_changelog};
use crate::target::{
    ChatTarget, is_chat_gone, is_topic_gone, send_document_plain, send_photo_html, send_plain,
    send_text_html,
};
use crate::{
    CB_NOOP_DISABLED, CB_PREFIX_JOIN, CB_PREFIX_RESTART_CANCEL, CB_PREFIX_RESTART_OK,
    CB_PREFIX_ROLL, CB_PREFIX_SAFE, CB_PREFIX_VOTE, TgBot,
};

use dnd_domain::CampaignId;
use dnd_domain::memory::{EntryKind, EpisodeSummary, EpistemicStatus};
use dnd_domain::model::{Ability, Campaign, CampaignRole, CharacterSheet, ItemStatus, UserId};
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
    WindowCloseLabel, log_biz_event,
};
use serde_json::{Value, json};
use teloxide::dispatching::Dispatcher;
use teloxide::prelude::*;
use teloxide::types::{
    ChatId, ChatMemberUpdated, InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode,
    ReactionType,
};
use teloxide::utils::command::BotCommands;
use tokio::sync::Mutex;
use uuid::Uuid;

const CALLBACK_TTL_MS: u64 = 12 * 60 * 60 * 1000;
const ONESHOT_CONFIRM_TTL_MS: u64 = 5 * 60 * 1000;
const CANCEL_ONESHOT_PREFIX: &str = "cancel-oneshot:";
const SWEEP_INTERVAL_MS: u64 = 30_000;
const TELEGRAM_MAX_CHARS: usize = 4000;
const MAX_DELIVERY_ATTEMPTS: u32 = 10;
const DELIVERY_RETRY_BASE_MS: u64 = 30_000;

fn delivery_retry_delay_ms(attempts: u32) -> u64 {
    DELIVERY_RETRY_BASE_MS.saturating_mul(1_u64 << attempts.min(5))
}

const WELCOME: &str = concat!(
    "<b>Привет! Я Ironscribe, ведущий для вашей игры в D&amp;D прямо в Telegram.</b>\n\n",
    "Я не читаю обычную переписку в чате и не влезаю в обсуждения. ",
    "Отвечаю только на команды и на реплаи прямо к моим сообщениям.\n\n",
    "<b>Как начать:</b>\n",
    "1. Запустите короткое приключение командой /new_oneshot.\n",
    "2. Выберите героя кнопкой под сценой или командой /join.\n",
    "3. Чтобы походить, ответьте реплаем на сообщение мастера.\n\n",
    "Полные правила игры и список всех команд: /rules",
);

const GROUP_JOIN_WELCOME: &str = concat!(
    "<b>Привет! Я Ironscribe, ведущий для вашей партии в D&amp;D прямо в этом чате.</b>\n\n",
    "Я не читаю вашу обычную переписку и не мешаю обсуждать планы (включен Privacy Mode). ",
    "Включаюсь только по командам и когда вы отвечаете реплаем прямо на мое сообщение.\n\n",
    "<b>Права администратора не нужны:</b> бот сам умеет убирать свои служебные сообщения (/cleanup). ",
    "В группах с топиками просто запустите /new_oneshot в нужном топике (или перенесите игру командой /topic).\n\n",
    "<b>С чего начать:</b>\n",
    "1. Введите /new_oneshot, чтобы запустить стартовое приключение.\n",
    "2. Каждый участник выбирает героя кнопкой под сценой (или командой /join).\n",
    "3. Чтобы заявить действие, ответьте реплаем на сцену и напишите, что делает ваш герой.\n\n",
    "Подробные правила и все команды всегда доступны по кнопке ниже или через /rules.",
);

const RULES_GUIDE: &str = concat!(
    "<b>Как играть с Ironscribe</b>\n\n",
    "<b>1. Как проходит ход</b>\n",
    "Мастер описывает сцену и спрашивает: «Что делаете?». ",
    "Обсуждайте план в чате как обычно, бот не мешает. ",
    "Когда решили, что делает ваш герой, ответьте <b>реплаем на сообщение мастера</b>.\n\n",
    "<b>2. Ставки, характеристики и честные кубики</b>\n",
    "Сначала бот покажет, как понял ваше действие, формулу броска, сложность (DC) и чем грозит неудача. ",
    "Характеристики героя (СИЛ, ЛОВ, ТЕЛ, ИНТ, МДР, ХАР), владения и состояния автоматически добавляются к броску; ",
    "HP — здоровье героя (0 HP = без сознания до помощи), AC — защита от атак. ",
    "Нажмите <b>«🎲 Рискнуть»</b> для броска (или <b>«🛡 Безопасно»</b>, чтобы пройти без броска, если предложен безопасный вариант). ",
    "Кубик бросает сам бот, без подкруток. Если передумали до броска, просто отредактируйте свой реплай.\n\n",
    "<b>3. Если кто-то занят</b>\n",
    "У каждого хода есть срок (обычно 12 часов). Если все активные игроки сходили, ход закрывается раньше. ",
    "Если кто-то не успел, история идет дальше, а герой не получает штрафов и не погибает. ",
    "Можно написать /pause, чтобы спокойно отойти, а потом /resume (бот кратко расскажет, что произошло без вас).\n\n",
    "<b>4. Общие решения</b>\n",
    "Когда группе нужно выбрать один путь, бот запускает голосование кнопками. ",
    "Те, кто сейчас молчит, не тормозят выбор.\n\n",
    "<b>Команды в чате:</b>\n",
    "/new_oneshot (начать новое приключение или /new_oneshot старт)\n",
    "/join (вступить в игру и получить героя)\n",
    "/hero (карточка твоего героя: HP, AC, статы, инвентарь)\n",
    "/rename (переименовать своего героя)\n",
    "/rules (показать эти правила)\n",
    "/status (кто уже сходил и сколько времени осталось)\n",
    "/summary (короткая сводка прошлых событий)\n",
    "/map (показать карту текущей сцены)\n",
    "/pause и /resume (поставить героя на паузу и вернуться)\n",
    "/extend (продлить время хода еще на 6 часов)\n",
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
            "{RULES_GUIDE}\n\nПоддержать бота на оплату ИИ: <a href=\"{0}\">{0}</a>",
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
        Start,
        #[command(description = "правила игры и команды")]
        Help,
        #[command(description = "правила игры простым языком")]
        Rules,
        #[command(description = "новое приключение (можно указать тему или starter)")]
        NewOneshot(String),
        #[command(description = "вступить в игру")]
        Join,
        #[command(description = "карточка твоего героя (HP, AC, статы, инвентарь)")]
        Hero,
        #[command(description = "переименовать своего героя")]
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
        #[command(description = "продлить время хода (+6ч)")]
        Extend,
        #[command(description = "скачать историю партии")]
        Export,
        #[command(description = "автоуборка служебных сообщений (/cleanup 300|off)")]
        Cleanup(String),
        #[command(description = "последние обновления бота")]
        Changelog,
        #[command(description = "вкл/выкл анонсы обновлений в чате")]
        ChangelogPost,
        #[command(description = "статус анонсов обновлений")]
        ChangelogStatus,
        #[command(description = "привязать партию к текущему топику")]
        Topic,
    }
}

pub use commands::Command;

const BILLING_ALERT_COOLDOWN_MS: u64 = 30 * 60 * 1_000;

fn sanitize_donate_url(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_owned();
    let parsed = reqwest::Url::parse(&trimmed).ok()?;
    matches!(parsed.scheme(), "https" | "http").then(|| parsed.to_string())
}

pub struct BotContext {
    pub coordinator: Arc<TurnCoordinator>,
    pub metrics: Arc<Metrics>,
    pub cleanup: Arc<CleanupTracker>,
    pub stakes_messages: Mutex<HashMap<(CampaignId, UserId, WindowId), MessageId>>,
    /// Optional validated HTTP(S) donation URL shown on billing exhaustion and `/start` / `/rules`.
    pub donate_url: Option<String>,
    /// Optional Telegram chat/topic for admin alerts (e.g. LLM balance/quota exhausted).
    pub admin_alert_target: Option<ChatTarget>,
    last_billing_alert_ms: AtomicU64,
}

impl BotContext {
    #[must_use]
    pub fn new(coordinator: Arc<TurnCoordinator>, metrics: Arc<Metrics>) -> Self {
        Self {
            coordinator,
            metrics,
            cleanup: Arc::new(CleanupTracker::new()),
            stakes_messages: Mutex::new(HashMap::new()),
            donate_url: None,
            admin_alert_target: None,
            last_billing_alert_ms: AtomicU64::new(0),
        }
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
}

async fn schedule_service_cleanup(bot: &TgBot, ctx: &BotContext, chat: ChatId, msg_id: MessageId) {
    let secs = ctx
        .coordinator
        .storage
        .get_chat_settings(chat.0)
        .await
        .map_or(crate::cleanup::DEFAULT_CLEANUP_SECS, |s| {
            s.auto_cleanup_secs
        });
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
    let chat_secs = ctx
        .coordinator
        .storage
        .get_chat_settings(chat.0)
        .await
        .map_or(crate::cleanup::DEFAULT_CLEANUP_SECS, |s| {
            s.auto_cleanup_secs
        });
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

async fn is_chat_admin(
    bot: &TgBot,
    chat: &teloxide::types::Chat,
    user_id: teloxide::types::UserId,
) -> bool {
    if chat.is_private() {
        return true;
    }
    bot.get_chat_member(chat.id, user_id)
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
    for term in &roll.terms {
        if let dnd_domain::dice::Term::Dice { sides: 20, .. } = term.term
            && let Some(kept) = term.rolls.iter().find(|r| r.kept)
        {
            return u8::try_from(kept.value).ok();
        }
    }
    None
}

const fn cmd_label(cmd: &Command) -> CommandLabel {
    match cmd {
        Command::Start => CommandLabel::Start,
        Command::Help => CommandLabel::Help,
        Command::Rules => CommandLabel::Rules,
        Command::NewOneshot(_) => CommandLabel::NewOneshot,
        Command::Join => CommandLabel::Join,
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
    }
}

fn friendly_error_message(err: &str) -> &'static str {
    if err.contains("llm:") || err.contains("provider") {
        "ИИ-мастер временно не смог ответить. Попробуй еще раз чуть позже."
    } else if err.contains("not a member") {
        "Ты еще не в партии. Нажми кнопку героя или введи /join."
    } else if err.contains("window is not open") || err.contains("no open") {
        "Это окно уже закрыто или обновлено. Проверь /status."
    } else if err.contains("current oneshot changed") {
        "Партия или окно уже изменились. Проверь /status."
    } else if err.contains("oneshot is still resolving") {
        "Текущее окно ещё подводит итог. Дождись ответа мастера."
    } else if err.contains("only a campaign DM") {
        "Заменить текущую партию может только её ведущий."
    } else if err.contains("paused") {
        "Твой персонаж сейчас на паузе. Вернуться: /resume."
    } else if err.contains("scenario generation is already in progress") {
        "Приключение уже генерируется для этого чата, подожди несколько секунд."
    } else if err.contains("scenario generation failed") {
        "Не удалось собрать корректное приключение. Активная партия не затронута. Попробуй еще раз или запусти /new_oneshot starter."
    } else if err.contains("already locked") {
        "Бросок по этому действию уже зафиксирован. Посмотри /status, кого еще ждет окно (или дождись доставки итога)."
    } else if err.contains("hero name must be") {
        "Имя героя должно быть от 2 до 32 символов."
    } else {
        "Не удалось выполнить действие. Проверь /status и попробуй еще раз."
    }
}

fn is_billing_exhausted_str(err: &str) -> bool {
    err.contains("billing or quota exhausted")
}

fn format_billing_exhausted_html(donate_url: Option<&str>, has_admin_alert: bool) -> String {
    match donate_url {
        Some(url) => format!(
            "У ИИ-мастера закончился баланс или лимит API. Ход не потерян, попробуйте чуть позже.\n\n\
             Поддержать бота на оплату ИИ: <a href=\"{0}\">{0}</a>",
            escape_html(url)
        ),
        None if has_admin_alert => {
            "У ИИ-мастера закончился баланс или лимит API. Ход не потерян, администратор уже уведомлен."
                .to_owned()
        }
        None => {
            "У ИИ-мастера закончился баланс или лимит API. Ход не потерян, попробуйте чуть позже."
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
    if let Err(err) = send_text_html(bot, admin_target, &alert, None).await {
        ctx.rollback_billing_alert_slot(prev_slot);
        tracing::warn!(error = %err, "failed to send admin billing alert");
    }
}

async fn report_error<E: std::fmt::Display>(
    bot: &TgBot,
    target: ChatTarget,
    err: E,
) -> ResponseResult<()> {
    let raw = err.to_string();
    tracing::warn!("bot error: {raw}");
    let _ = send_text_html(bot, target, friendly_error_message(&raw), None).await;
    Ok(())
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
        let _ = send_text_html(bot, target, &html, None).await;
        maybe_notify_admin_billing_exhausted(bot, ctx, target, &raw).await;
        return Ok(());
    }
    let _ = send_text_html(bot, target, friendly_error_message(&raw), None).await;
    Ok(())
}

macro_rules! try_or_report {
    ($res:expr, $bot:expr, $target:expr, $ctx:expr) => {
        match $res {
            Ok(value) => value,
            Err(err) => return report_error_with_ctx(&$bot, $target, &$ctx, err).await,
        }
    };
    ($res:expr, $bot:expr, $target:expr) => {
        match $res {
            Ok(value) => value,
            Err(err) => return report_error(&$bot, $target, err).await,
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

#[must_use]
pub fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[must_use]
pub fn chunk_message(text: &str, max_chars: usize) -> Vec<String> {
    let max = max_chars.max(1);
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.split('\n') {
        if line.chars().count() <= max {
            let extra = usize::from(!current.is_empty());
            if !current.is_empty() && current.chars().count() + extra + line.chars().count() > max {
                chunks.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push('\n');
            }
            current.push_str(line);
            continue;
        }
        if !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
        }
        let mut rest = line;
        while !rest.is_empty() {
            let cut = rest
                .char_indices()
                .nth(max)
                .map_or(rest.len(), |(idx, _)| idx);
            chunks.push(rest[..cut].to_string());
            rest = &rest[cut..];
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn fmt_msk(ms: u64) -> String {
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
    format!("{day:02}.{month:02}.{year:04} {h:02}:{m:02} MSK")
}

fn fmt_remaining(deadline_ms: u64, now: u64) -> String {
    let left_s = deadline_ms.saturating_sub(now) / 1_000;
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

fn format_stakes_card(stakes: &StakesProposal) -> String {
    let mut card = format!(
        "<b>Ставки за действие</b>\nПонял так: {}\n",
        escape_html(&stakes.understood_intent),
    );
    if let Some(leverage) = stakes.leverage_label.as_deref() {
        let _ = writeln!(card, "Бонус от детали: {}", escape_html(leverage));
    }
    if let Some(label) = stakes.check_label.as_deref() {
        let _ = writeln!(card, "Проверка: {}", escape_html(label));
    }
    if let Some(formula) = &stakes.formula {
        if let Some(breakdown) = stakes.formula_breakdown.as_deref() {
            let _ = writeln!(
                card,
                "Формула: <code>{formula}</code> ({})",
                escape_html(breakdown)
            );
        } else {
            let _ = writeln!(card, "Формула: <code>{formula}</code>");
        }
    }
    if let Some(dc) = stakes.dc {
        let difficulty = stakes.difficulty_label.as_deref().unwrap_or("сложность");
        let _ = writeln!(card, "Цель: DC {dc} ({})", escape_html(difficulty));
        if !stakes.failure_cost.is_empty() {
            let _ = writeln!(card, "Цена провала: {}", escape_html(&stakes.failure_cost));
        }
        if !stakes.safe_fallback.is_empty() {
            let _ = writeln!(
                card,
                "Безопасный вариант: {}",
                escape_html(&stakes.safe_fallback)
            );
        }
        card.push_str("<i>Обещание мастера: последствия провала не жестче названной цены.</i>");
    } else {
        card.push_str("<i>Бросок не нужен — действие выполнится без риска.</i>");
    }
    card
}

fn slot_label(names: &HashMap<UserId, String>, user: UserId) -> String {
    names
        .get(&user)
        .map_or_else(|| format!("Игрок {}", user.0), |n| escape_html(n))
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
    let mut out = format!(
        "<b>Табло окна ({})</b> | дедлайн: {}\n",
        kind_label(window.kind),
        fmt_msk(window.deadline_ms),
    );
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
                PlayerSlotState::Pending => "ход не сдан".to_string(),
                PlayerSlotState::Paused { missed_streak } => {
                    format!("на паузе (пропущено: {missed_streak})")
                }
                PlayerSlotState::ActionRecorded {
                    text,
                    locked_roll,
                    ready,
                    ..
                } => {
                    if let Some(roll) = locked_roll {
                        format!("готово, бросок {}", roll.total)
                    } else if *ready {
                        format!("готово: {}", escape_html(text))
                    } else {
                        format!("записано: {}", escape_html(text))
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

fn format_waiting_summary(window: &ActionWindow, names: &HashMap<UserId, String>) -> String {
    let mut ready = Vec::new();
    let mut waiting = Vec::new();
    let mut paused = Vec::new();
    let ready_label = match window.kind {
        WindowKind::Action => {
            for (user, state) in &window.slots {
                let name = slot_label(names, *user);
                match state {
                    PlayerSlotState::ActionRecorded { ready: true, .. } => ready.push(name),
                    PlayerSlotState::Paused { .. } => paused.push(name),
                    PlayerSlotState::Pending
                    | PlayerSlotState::ActionRecorded { ready: false, .. } => waiting.push(name),
                }
            }
            "Готовы"
        }
        WindowKind::Vote => {
            for (user, state) in &window.slots {
                let name = slot_label(names, *user);
                if matches!(state, PlayerSlotState::Paused { .. }) {
                    paused.push(name);
                } else if window
                    .vote
                    .as_ref()
                    .is_some_and(|vote| vote.votes.contains_key(user))
                {
                    ready.push(name);
                } else {
                    waiting.push(name);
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
    let last_start = chars.len().saturating_sub(len);
    (from..=last_start).find(|&j| {
        if len == 1 {
            chars[j] == '*' && j > 0 && chars[j - 1] != ' '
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

fn without_turn_invitation(narration: &str) -> &str {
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

fn format_resolution(res: &WindowResolution) -> String {
    let heading = if res.is_campaign_finished {
        "<b>Партия завершена (финал)</b>"
    } else {
        "<b>Итог окна</b>"
    };
    let mut out = format!(
        "{heading}\n{}\n",
        render_dm_html(without_turn_invitation(&res.narration))
    );
    if let Some(intro) = res.next_scene_intro.as_deref() {
        let _ = writeln!(out, "\n{}", escape_html(intro));
    }
    if !res.roll_summaries.is_empty() {
        out.push_str("\n<b>Броски</b>\n");
        for line in &res.roll_summaries {
            let _ = writeln!(out, "- <code>{}</code>", escape_html(line));
        }
    }
    if !res.state_changes.is_empty() {
        out.push_str("\n<b>Состояние отряда</b>\n");
        for change in &res.state_changes {
            let _ = writeln!(out, "- {}", escape_html(change));
        }
    }
    if let Some(summary) = &res.summary {
        let _ = writeln!(
            out,
            "\nСводка эпизода #{} (/summary)",
            summary.episode_number
        );
    }
    if res.is_campaign_finished {
        out.push_str(
            "\nИстория партии готова к выгрузке: /export. Начать новое приключение: /new_oneshot.",
        );
    } else if let Some(next) = &res.next_window {
        let _ = writeln!(
            out,
            "Следующее окно ({}): до {}",
            kind_label(next.kind),
            fmt_msk(next.deadline_ms)
        );
        if next.kind == WindowKind::Action {
            out.push_str("\n<b>Что делаете?</b> (ответьте реплаем на это сообщение)");
        }
    }
    out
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

async fn send_html_chunked(
    bot: &TgBot,
    target: ChatTarget,
    html: &str,
) -> ResponseResult<Option<MessageId>> {
    let mut first_id = None;
    for chunk in chunk_message(html, TELEGRAM_MAX_CHARS) {
        let sent = send_text_html(bot, target, &chunk, None).await?;
        if first_id.is_none() {
            first_id = Some(sent.id);
        }
    }
    Ok(first_id)
}

async fn record_window_prompt_message(
    storage: &Arc<dyn Storage>,
    campaign_id: &CampaignId,
    window_id: &WindowId,
    msg_id: MessageId,
) {
    for attempt in 0..3 {
        let open = match storage.get_open_window(campaign_id).await {
            Ok(open) => open,
            Err(err) => {
                tracing::warn!(error = %err, "record_window_prompt_message: get_open_window failed");
                return;
            }
        };
        let Some(mut open) = open.filter(|w| w.id == *window_id) else {
            return;
        };
        if open.scoreboard_message_id.is_some() {
            return;
        }
        open.scoreboard_message_id = Some(i64::from(msg_id.0));
        match storage.upsert_window(&open).await {
            Ok(_) => return,
            Err(dnd_storage::StorageError::VersionConflict { .. }) if attempt < 2 => {}
            Err(err) => {
                tracing::warn!(error = %err, "record_window_prompt_message: upsert_window failed");
                return;
            }
        }
    }
}

/// Shared group buttons use `UserId(0)` so any group member can click them.
const SHARED_BUTTON_USER: UserId = UserId(0);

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
    let m = |ab: Ability| format!("{:+}", sheet.abilities.modifier(ab));
    format!(
        "<b>Герой: {}</b> (ур. {})\nHP {}/{} | AC {}\nСИЛ {} · ЛОВ {} · ТЕЛ {} · ИНТ {} · МДР {} · ХАР {}\nСнаряжение: {}",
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
    now: u64,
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
                    expires_at_ms: now + CALLBACK_TTL_MS,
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
    "Рисую тайные ходы и раздаю NPC подозрительные приметы...",
    "Завожу часы угрозы и проверяю, чтобы до финала точно можно было дойти...",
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
    bot: TgBot,
    chat: ChatId,
    msg_id: MessageId,
}

impl GenerationProgress {
    async fn start(bot: &TgBot, target: ChatTarget, seed: u64) -> Option<Self> {
        let offset = usize::try_from(seed % (GENERATION_PROGRESS_QUIPS.len() as u64)).unwrap_or(0);
        let initial = format_generation_progress(0, offset);
        let sent = send_text_html(bot, target, &initial, None).await.ok()?;
        let bg_bot = bot.clone();
        let chat = target.chat_id;
        let msg_id = sent.id;
        let handle = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(3_500));
            interval.tick().await; // skip immediate tick (step 0 already sent)
            for step in 1..=12 {
                interval.tick().await;
                let text = format_generation_progress(step, offset);
                let _ = bg_bot
                    .edit_message_text(chat, msg_id, text)
                    .parse_mode(ParseMode::Html)
                    .await;
            }
        });
        Some(Self {
            handle,
            bot: bot.clone(),
            chat,
            msg_id,
        })
    }

    async fn finish(self, ctx: &BotContext) {
        self.handle.abort();
        if self
            .bot
            .delete_message(self.chat, self.msg_id)
            .await
            .is_err()
        {
            schedule_service_cleanup(&self.bot, ctx, self.chat, self.msg_id).await;
        }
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

async fn send_started_oneshot(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    campaign: &Campaign,
    window: &ActionWindow,
    now: u64,
) -> ResponseResult<()> {
    let mut text = format!(
        "<b>Ваншот «{}» запущен.</b>\n\n",
        escape_html(&campaign.name)
    );
    if let Some((title, seed)) = ctx
        .coordinator
        .scene_intro_for_campaign(&campaign.id, &window.scene_id)
        .await
    {
        let _ = writeln!(
            text,
            "<b>Сцена: {}</b>\n{}\n\n<b>Что делаете?</b>",
            escape_html(&title),
            escape_html(&seed),
        );
    }
    if let Ok(chars) = ctx.coordinator.storage.list_characters(&campaign.id).await
        && let Some(owner_hero) = chars.iter().find(|c| c.owner == campaign.owner)
    {
        let _ = writeln!(text, "\n{}\n", format_hero_card(owner_hero));
    }
    text.push_str(
        "Отвечай реплаем на это сообщение, чтобы записать действие.\nСменить класс до первого хода или присоединиться можно кнопками ниже (или командой /join).\n\n",
    );
    let names = load_player_names(ctx, &campaign.id).await;
    text.push_str(&format_scoreboard(window, &names));
    let keyboard = match build_join_keyboard(ctx, &campaign.id, now).await {
        Ok(keyboard) => keyboard,
        Err(err) => return report_error(bot, target, err).await,
    };
    let sent = send_text_html(bot, target, &text, Some(keyboard)).await?;
    record_window_prompt_message(&ctx.coordinator.storage, &campaign.id, &window.id, sent.id).await;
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
        "<b>Уже идёт партия «{}».</b>\n",
        escape_html(&campaign.name)
    );
    if campaign.telegram_thread_id == target.thread_id_i32() {
        if let Some((title, _)) = ctx
            .coordinator
            .scene_intro_for_campaign(&campaign.id, &window.scene_id)
            .await
        {
            let _ = writeln!(text, "Сцена: {}.", escape_html(&title));
        }
        text.push_str(
            "Чтобы продолжить, ответьте на последнее сообщение мастера. Состояние окна: /status.\n",
        );
    } else {
        text.push_str("Чтобы продолжить, вернитесь в топик, в котором идёт игра.\n");
    }
    if window.status == WindowStatus::Closing {
        text.push_str("Мастер подводит итог текущего окна.");
    } else {
        let _ = writeln!(
            text,
            "Дедлайн текущего окна: {}.",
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
            return report_error(bot, target, err).await;
        }
        text.push_str("\nНачать новую партию? Текущее окно закроется, история сохранится.");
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
    send_text_html(bot, target, &text, keyboard).await?;
    Ok(())
}

async fn send_resolution_with_buttons(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &BotContext,
    res: &WindowResolution,
    now: u64,
) -> ResponseResult<()> {
    let chunks = chunk_message(&format_resolution(res), TELEGRAM_MAX_CHARS);
    for (idx, chunk) in chunks.iter().enumerate() {
        let sent = send_text_html(bot, target, chunk, None).await?;
        if idx == 0
            && let Some(next) = res.next_window.as_ref()
        {
            record_window_prompt_message(
                &ctx.coordinator.storage,
                &next.campaign_id,
                &next.id,
                sent.id,
            )
            .await;
        }
    }
    if let Some(next) = &res.next_window
        && let Some(vote) = &next.vote
    {
        let mut rows = Vec::new();
        for option in &vote.options {
            let token = short_token();
            if ctx
                .coordinator
                .storage
                .put_ui_callback(&UiCallback {
                    token: token.clone(),
                    campaign_id: next.campaign_id.clone(),
                    user_id: SHARED_BUTTON_USER,
                    action_kind: "vote".to_string(),
                    payload: json!({ "option_id": option.id, "window_id": next.id.0 }),
                    expires_at_ms: now + CALLBACK_TTL_MS,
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
        if !rows.is_empty() {
            send_text_html(
                bot,
                target,
                &format!(
                    "<b>Голосование:</b> {}\n<i>Можно уточнить детали у мастера реплаем, а проголосовать кнопкой ниже.</i>",
                    escape_html(&vote.prompt)
                ),
                Some(InlineKeyboardMarkup::new(rows)),
            )
            .await?;
        }
    }
    Ok(())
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
            outcome: OutcomeLabel::Ok,
        }
    }

    fn mark_error(&mut self) {
        self.outcome = OutcomeLabel::Error;
    }
}

impl Drop for CommandOutcomeGuard {
    fn drop(&mut self) {
        self.metrics
            .record_command(self.label.clone(), self.outcome.clone());
    }
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0))]
pub async fn handle_command(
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

    match cmd {
        Command::Start => {
            send_text_html(
                &bot,
                target,
                WELCOME,
                Some(welcome_keyboard(ctx.donate_url.as_deref())),
            )
            .await?;
            return Ok(());
        }
        Command::Help | Command::Rules => {
            let sent = send_text_html(
                &bot,
                target,
                &rules_guide_html(ctx.donate_url.as_deref()),
                None,
            )
            .await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Command::Changelog => {
            let sent = send_text_html(&bot, target, &format_recent_changelog(2), None).await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Command::ChangelogStatus => {
            let settings = try_or_report!(storage.get_chat_settings(chat_id).await, bot, target);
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
            let sent = send_text_html(&bot, target, &text, None).await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Command::ChangelogPost => {
            if !is_chat_admin(&bot, &msg.chat, from.id).await {
                let sent = send_plain(
                    &bot,
                    target,
                    "Менять настройку анонсов может только администратор чата.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            let settings = try_or_report!(storage.get_chat_settings(chat_id).await, bot, target);
            let next = !settings.changelog_enabled;
            try_or_report!(
                storage.set_chat_changelog_enabled(chat_id, next).await,
                bot,
                target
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
            let sent = send_plain(&bot, target, reply).await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Command::Cleanup(arg) => {
            let trimmed = arg.trim();
            if trimmed.is_empty() {
                let settings =
                    try_or_report!(storage.get_chat_settings(chat_id).await, bot, target);
                let text = format!(
                    "<b>Автоуборка служебных сообщений:</b> {}\n\nСцены мастера, итоги ходов, карты и сообщения игроков бот никогда не удаляет. Убираются только справка, ошибки и технические подтверждения.\n\nНастроить: <code>/cleanup 300</code> (от 10 до 3600 с) или <code>/cleanup off</code>.",
                    format_cleanup_duration(settings.auto_cleanup_secs),
                );
                let sent = send_text_html(&bot, target, &text, None).await?;
                schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            if !is_chat_admin(&bot, &msg.chat, from.id).await {
                let sent = send_plain(
                    &bot,
                    target,
                    "Менять автоуборку может только администратор чата.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            let Some(secs) = parse_cleanup_arg(trimmed) else {
                let sent = send_plain(
                    &bot,
                    target,
                    "Укажи число от 10 до 3600 секунд (например, /cleanup 300) или /cleanup off.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            };
            try_or_report!(
                storage.set_chat_cleanup_secs(chat_id, secs).await,
                bot,
                target
            );
            let sent = send_plain(
                &bot,
                target,
                &format!(
                    "Автоуборка служебных сообщений: {}.",
                    format_cleanup_duration(secs)
                ),
            )
            .await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Command::NewOneshot(raw_arg) => {
            let now = now_ms();
            let mode = parse_oneshot_mode(&raw_arg);
            let has_open_campaign = match storage.get_campaign_by_chat(chat_id).await {
                Ok(Some(prev)) => storage
                    .get_open_window(&prev.id)
                    .await
                    .ok()
                    .flatten()
                    .is_some(),
                _ => false,
            };
            let progress = if matches!(mode, OneshotMode::Generated { .. }) && !has_open_campaign {
                GenerationProgress::start(&bot, target, now).await
            } else {
                None
            };
            let result = ctx
                .coordinator
                .start_oneshot_with_mode(
                    chat_id,
                    target.thread_id_i32(),
                    user,
                    WindowPreset::Standard12h,
                    mode,
                    now,
                )
                .await;
            if let Some(p) = progress {
                p.finish(&ctx).await;
            }
            match result {
                Ok((campaign, window)) => {
                    send_started_oneshot(&bot, target, &ctx, &campaign, &window, now).await?;
                }
                Err(EngineError::ActiveOneshot { campaign, window }) => {
                    send_active_oneshot(
                        &bot, target, &ctx, &campaign, &window, user, &raw_arg, now,
                    )
                    .await?;
                }
                Err(err) => {
                    cmd_guard.mark_error();
                    return report_error_with_ctx(&bot, target, &ctx, err).await;
                }
            }
            return Ok(());
        }
        Command::Join
        | Command::Hero
        | Command::Rename(_)
        | Command::Pause
        | Command::Resume
        | Command::Status
        | Command::Summary
        | Command::Map
        | Command::Extend
        | Command::Export
        | Command::Topic => {}
    }

    let Some(campaign) = try_or_report!(storage.get_campaign_by_chat(chat_id).await, bot, target)
    else {
        let sent = send_plain(
            &bot,
            target,
            "Кампания в этом чате не найдена. Запусти /new_oneshot.",
        )
        .await?;
        schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
        return Ok(());
    };

    match cmd {
        Command::Join => {
            let existing = try_or_report!(storage.list_characters(&campaign.id).await, bot, target);
            let archetype = match existing.len() % 4 {
                0 => PregenArchetype::Fighter,
                1 => PregenArchetype::Rogue,
                2 => PregenArchetype::Cleric,
                _ => PregenArchetype::Wizard,
            };
            let sheet = try_or_report!(
                ctx.coordinator
                    .join_with_pregen(&campaign.id, user, archetype)
                    .await,
                bot,
                target
            );
            send_text_html(&bot, target, &format_hero_card(&sheet), None).await?;
        }
        Command::Hero => {
            let chars = try_or_report!(storage.list_characters(&campaign.id).await, bot, target);
            if let Some(sheet) = chars.into_iter().find(|c| c.owner == user) {
                let sent = send_text_html(&bot, target, &format_hero_card(&sheet), None).await?;
                schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            } else {
                let sent = send_plain(
                    &bot,
                    target,
                    "У тебя еще нет героя в этой партии. Вступи командой /join или кнопкой под сценой.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
            }
        }
        Command::Rename(raw_name) => {
            if raw_name.trim().is_empty() {
                let sent = send_plain(&bot, target, "Укажи новое имя героя: /rename Имя").await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            let sheet = try_or_report!(
                ctx.coordinator
                    .rename_character(&campaign.id, user, &raw_name)
                    .await,
                bot,
                target
            );
            send_text_html(&bot, target, &format_hero_card(&sheet), None).await?;
        }
        Command::Pause => {
            try_or_report!(
                ctx.coordinator.pause_player(&campaign.id, user).await,
                bot,
                target
            );
            let sent = send_plain(
                &bot,
                target,
                "Ты на паузе. Вернуться с догонялкой: /resume.",
            )
            .await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
        }
        Command::Resume => {
            let catchup = try_or_report!(
                ctx.coordinator
                    .resume_player_catchup(&campaign.id, user)
                    .await,
                bot,
                target
            );
            send_text_html(&bot, target, &render_dm_html(&catchup), None).await?;
        }
        Command::Status => {
            if let Some(window) =
                try_or_report!(storage.get_open_window(&campaign.id).await, bot, target)
            {
                let names = load_player_names(&ctx, &campaign.id).await;
                let sent =
                    send_text_html(&bot, target, &format_scoreboard(&window, &names), None).await?;
                schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            } else {
                let sent = send_plain(&bot, target, "Открытого окна нет.").await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
            }
        }
        Command::Summary => {
            if let Some(summary) = try_or_report!(
                storage.get_latest_episode_summary(&campaign.id).await,
                bot,
                target
            ) {
                send_text_html(&bot, target, &format_summary(&summary), None).await?;
            } else {
                let sent = send_plain(&bot, target, "Сводок пока нет.").await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
            }
        }
        Command::Map => {
            let scene_id = try_or_report!(
                storage.get_current_scene_id(&campaign.id).await,
                bot,
                target
            );
            let scenario = try_or_report!(
                ctx.coordinator.scenario_for_campaign(&campaign.id).await,
                bot,
                target
            );
            let map = match scene_map(&scenario, scene_id) {
                Ok(map) => map,
                Err(text) => {
                    let sent = send_plain(&bot, target, &text).await?;
                    schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                    return Ok(());
                }
            };
            ctx.metrics.record_map_render();
            let png = try_or_report!(dnd_map::render_png(&map), bot, target);
            let caption = format!(
                "<b>Карта: {}</b> ({}x{}, 1 клетка = 5 фт)",
                escape_html(&map.title),
                map.width,
                map.height
            );
            send_photo_html(&bot, target, png, "ironscribe-map.png", &caption).await?;
        }
        Command::Extend => {
            let now = now_ms();
            let window = try_or_report!(
                ctx.coordinator
                    .extend_window_deadline(&campaign.id, user, 6 * 3_600_000, now)
                    .await,
                bot,
                target
            );
            let names = load_player_names(&ctx, &campaign.id).await;
            let text = format!(
                "Дедлайн продлен на 6 часов.\n\n{}",
                format_scoreboard(&window, &names)
            );
            send_text_html(&bot, target, &text, None).await?;
        }
        Command::Export => {
            let chars = try_or_report!(storage.list_characters(&campaign.id).await, bot, target);
            let summary = try_or_report!(
                storage.get_latest_episode_summary(&campaign.id).await,
                bot,
                target
            );
            let mut md = format!(
                "# {}\n\n- Ход: {}\n\n## Герои\n",
                campaign.name, campaign.turn.0
            );
            for ch in &chars {
                let _ = writeln!(
                    md,
                    "- **{}** (ур. {}, HP {}/{}, AC {})",
                    ch.name, ch.level, ch.hp_current, ch.hp_max, ch.ac
                );
            }
            if let Some(s) = summary {
                let _ = writeln!(md, "\n## Сводка эпизода #{}", s.episode_number);
                for entry in &s.entries {
                    let _ = writeln!(md, "- [{:?}] {}", entry.status, entry.text);
                }
            }
            send_document_plain(
                &bot,
                target,
                md.into_bytes(),
                "ironscribe-export.md",
                "Экспорт кампании в Markdown.",
            )
            .await?;
        }
        Command::Topic => {
            if campaign.owner != user && !is_chat_admin(&bot, &msg.chat, from.id).await {
                let sent = send_plain(
                    &bot,
                    target,
                    "Переносить партию в другой топик может владелец партии или администратор чата.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            try_or_report!(
                storage
                    .set_campaign_thread_id(&campaign.id, target.thread_id_i32())
                    .await,
                bot,
                target
            );
            let reply_text = if target.thread_id.is_some() {
                "Готово: партия привязана к этому топику. Автоматические сводки и дедлайны будут приходить сюда."
            } else {
                "Готово: привязка к отдельному топику снята (ответы пойдут в основной чат / General)."
            };
            let sent = send_plain(&bot, target, reply_text).await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
        }
        Command::Start
        | Command::Help
        | Command::Rules
        | Command::NewOneshot(_)
        | Command::Cleanup(_)
        | Command::Changelog
        | Command::ChangelogPost
        | Command::ChangelogStatus => {}
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0))]
pub async fn handle_reply_action(
    bot: TgBot,
    msg: Message,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let Some(from) = msg.from.as_ref() else {
        return Ok(());
    };
    let Some(reply) = msg.reply_to_message() else {
        return Ok(());
    };
    let is_topic_root_reply = msg.is_topic_message && Some(reply.id) == msg.thread_id.map(|t| t.0);
    if !reply.from.as_ref().is_some_and(|f| f.is_bot)
        || reply.forum_topic_created().is_some()
        || is_topic_root_reply
    {
        return Ok(());
    }
    let Some(text) = msg.text() else {
        return Ok(());
    };

    let target = ChatTarget::from_message(&msg);
    let chat = target.chat_id;
    let user = to_domain_user(from.id.0);
    let now = now_ms();
    let storage = &ctx.coordinator.storage;
    let (chat_type_lbl, chat_type_str, chat_title) = chat_meta(&msg.chat);
    ctx.metrics
        .record_update(UpdateKind::Message, chat_type_lbl);
    let _ = storage
        .upsert_bot_chat(chat.0, chat_type_str, chat_title, "active", now)
        .await;

    let Some(campaign) = try_or_report!(storage.get_campaign_by_chat(chat.0).await, bot, target)
    else {
        return Ok(());
    };

    if let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
        && open_window
            .scoreboard_message_id
            .is_some_and(|boundary| i64::from(reply.id.0) < boundary)
    {
        let scene_title = ctx
            .coordinator
            .scene_intro_for_campaign(&campaign.id, &open_window.scene_id)
            .await
            .map_or_else(|| open_window.scene_id.clone(), |(title, _)| title);
        let mut notice = format!(
            "<b>Это сообщение относится к прошлому окну, оно уже закрыто.</b>\nСейчас идет сцена «{}» ({}).",
            escape_html(&scene_title),
            kind_label(open_window.kind),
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
            "\n\nЧтобы подействовать в текущем ходе, ответь реплаем на последнее сообщение мастера.",
        );
        let sent = send_text_html(&bot, target, &notice, None).await?;
        schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
        return Ok(());
    }

    // Quick visual ack via Telegram reaction (best-effort; silently ignored if chat disallows).
    let _ = bot
        .set_message_reaction(chat, msg.id)
        .reaction(vec![ReactionType::Emoji {
            emoji: "👀".to_owned(),
        }])
        .await;

    let (window_id, stakes) = match ctx
        .coordinator
        .submit_action(
            &campaign.id,
            user,
            text.to_string(),
            i64::from(msg.id.0),
            now,
        )
        .await
    {
        Ok(SubmitOutcome::ActionRecorded { window_id, stakes }) => (window_id, stakes),
        Ok(SubmitOutcome::QuestionAnswered { answer }) => {
            send_text_html(&bot, target, &render_dm_html(&answer), None).await?;
            return Ok(());
        }
        Err(EngineError::NoOpenWindow) => {
            let sent = send_plain(&bot, target, "Сейчас нет открытого окна действия.").await?;
            schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
            return Ok(());
        }
        Err(err) => return report_error_with_ctx(&bot, target, &ctx, err).await,
    };

    let _ = bot
        .set_message_reaction(chat, msg.id)
        .reaction(vec![ReactionType::Emoji {
            emoji: "🎲".to_owned(),
        }])
        .await;

    let token = short_token();
    try_or_report!(
        storage
            .put_ui_callback(&UiCallback {
                token: token.clone(),
                campaign_id: campaign.id.clone(),
                user_id: user,
                action_kind: "roll_now".to_string(),
                payload: json!({ "window_id": window_id.0 }),
                expires_at_ms: now + CALLBACK_TTL_MS,
            })
            .await,
        bot,
        target
    );

    let confirm_label = if stakes.formula.is_some() {
        "🎲 Рискнуть"
    } else {
        "✅ Подтвердить действие"
    };
    let mut row = vec![InlineKeyboardButton::callback(
        confirm_label,
        format!("{CB_PREFIX_ROLL}{token}"),
    )];
    if stakes.formula.is_some() && !stakes.safe_fallback.trim().is_empty() {
        let sf_token = short_token();
        if storage
            .put_ui_callback(&UiCallback {
                token: sf_token.clone(),
                campaign_id: campaign.id.clone(),
                user_id: user,
                action_kind: "safe_fallback".to_string(),
                payload: json!({ "window_id": window_id.0 }),
                expires_at_ms: now + CALLBACK_TTL_MS,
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
    let keyboard = InlineKeyboardMarkup::new(vec![row]);
    let card_html = format_stakes_card(&stakes);
    let key = (campaign.id.clone(), user, window_id.clone());
    let existing_msg = { ctx.stakes_messages.lock().await.get(&key).copied() };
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
    if let Some(msg_id) = existing_msg
        && bot
            .edit_message_text(chat, msg_id, &card_html)
            .parse_mode(ParseMode::Html)
            .reply_markup(keyboard.clone())
            .await
            .is_ok()
    {
        return Ok(());
    }
    let sent = send_text_html(&bot, target, &card_html, Some(keyboard)).await?;
    let mut map = ctx.stakes_messages.lock().await;
    if map.len() >= 1024 {
        map.clear();
    }
    map.insert(key, sent.id);
    Ok(())
}

#[allow(clippy::too_many_lines)]
#[tracing::instrument(skip_all)]
pub async fn handle_callback(
    bot: TgBot,
    q: CallbackQuery,
    ctx: Arc<BotContext>,
) -> ResponseResult<()> {
    let user = to_domain_user(q.from.id.0);
    let Some(data) = q.data.as_deref() else {
        return Ok(());
    };
    if data == CB_NOOP_DISABLED {
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    }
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
    if cancel_token.is_none() && token == INFO_RULES_CALLBACK {
        bot.answer_callback_query(q.id).await?;
        if let Some(msg) = q.message {
            let target =
                callback_target.unwrap_or_else(|| ChatTarget::from_db(msg.chat().id.0, None));
            let sent = send_text_html(
                &bot,
                target,
                &rules_guide_html(ctx.donate_url.as_deref()),
                None,
            )
            .await?;
            schedule_service_cleanup(&bot, &ctx, target.chat_id, sent.id).await;
        }
        return Ok(());
    }

    let storage = &ctx.coordinator.storage;
    let now = now_ms();
    let cb = match storage.get_ui_callback(token, now).await {
        Ok(Some(cb)) if cb.user_id == SHARED_BUTTON_USER || cb.user_id == user => {
            bot.answer_callback_query(q.id).await?;
            cb
        }
        Ok(Some(_)) => {
            bot.answer_callback_query(q.id)
                .text("Эта кнопка принадлежит другому игроку.")
                .await?;
            return Ok(());
        }
        Ok(None) => {
            bot.answer_callback_query(q.id)
                .text("Кнопка устарела.")
                .await?;
            return Ok(());
        }
        Err(err) => {
            tracing::warn!("get_ui_callback({token}): {err}");
            bot.answer_callback_query(q.id).await?;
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
    if let Some(msg_id) = callback_msg_id {
        ctx.cleanup.cancel(chat, msg_id, &ctx.metrics).await;
    }

    if cancel_token.is_some() && cb.action_kind != "replace_oneshot" {
        return Ok(());
    }
    match cb.action_kind.as_str() {
        "replace_oneshot" => {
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
                target
            ) {
                send_plain(&bot, target, "Подтверждение уже использовано или устарело.").await?;
                return Ok(());
            }
            if let Some(msg_id) = callback_msg_id {
                clear_inline_buttons(&bot, chat, msg_id).await;
            }
            if cancel_token.is_some() {
                send_plain(&bot, target, "Текущая партия продолжается.").await?;
                return Ok(());
            }
            let window_id = WindowId(window_id.to_owned());
            let requested_arg = cb
                .payload
                .get("arg")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mode = parse_oneshot_mode(requested_arg);
            let progress = if matches!(mode, OneshotMode::Generated { .. }) {
                GenerationProgress::start(&bot, target, now).await
            } else {
                None
            };
            let replace_res = ctx
                .coordinator
                .replace_oneshot_with_mode(
                    chat.0,
                    target.thread_id_i32(),
                    user,
                    &cb.campaign_id,
                    &window_id,
                    mode,
                    now,
                )
                .await;
            if let Some(p) = progress {
                p.finish(&ctx).await;
            }
            let (campaign, window) = try_or_report!(replace_res, bot, target, ctx);
            send_started_oneshot(&bot, target, &ctx, &campaign, &window, now).await?;
        }
        "roll_now" => {
            if let Some(expected_window_id) = cb.payload.get("window_id").and_then(Value::as_str)
                && let Ok(Some(open)) = storage.get_open_window(&cb.campaign_id).await
                && open.id.0 != expected_window_id
            {
                if let Some(msg_id) = callback_msg_id {
                    clear_inline_buttons(&bot, chat, msg_id).await;
                }
                let sent = send_plain(
                    &bot,
                    target,
                    "Эта карточка ставок относится к прошлому окну.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            let t_res = Instant::now();
            let (roll, outcome, resolution) = try_or_report!(
                ctx.coordinator
                    .confirm_and_roll_now(&cb.campaign_id, user, now)
                    .await,
                bot,
                target,
                ctx
            );
            if resolution.is_some() {
                ctx.metrics
                    .record_turn_resolution(t_res.elapsed().as_secs_f64());
            }
            if let Some(msg_id) = callback_msg_id {
                let badge = match (&roll, outcome) {
                    (Some(r), Some(out)) => format!("🎲 {} · {}", r.total, out.label_ru()),
                    (Some(r), None) => format!("🎲 {}", r.total),
                    (None, _) => "✅ Подтверждено".to_owned(),
                };
                set_disabled_result_button(&bot, chat, msg_id, &badge).await;
                schedule_service_cleanup(&bot, &ctx, chat, msg_id).await;
            }
            let mut text = match (&roll, outcome) {
                (Some(r), out) => {
                    ctx.metrics.record_roll(extract_natural_d20(r));
                    let _ = storage
                        .increment_chat_activity(campaign.telegram_chat_id, 0, 1, 0, now)
                        .await;
                    log_biz_event(
                        "dice_roll",
                        campaign.telegram_chat_id,
                        None,
                        Some(&campaign.id.0),
                        &r.to_string(),
                    );
                    if let Some(verdict) = out {
                        format!(
                            "Бросок: <code>{}</code> ({})",
                            escape_html(&r.to_string()),
                            verdict.label_ru()
                        )
                    } else {
                        format!("Бросок: <code>{}</code>", escape_html(&r.to_string()))
                    }
                }
                (None, _) => "Действие зафиксировано.".to_string(),
            };
            if resolution.is_none()
                && let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                && cb
                    .payload
                    .get("window_id")
                    .and_then(Value::as_str)
                    .is_none_or(|expected| open_window.id.0 == expected)
            {
                let names = load_player_names(&ctx, &campaign.id).await;
                let waiting = format_waiting_summary(&open_window, &names);
                if !waiting.is_empty() {
                    let _ = write!(text, "\n{waiting}");
                }
            }
            send_html_chunked(&bot, target, &text).await?;
            if let Some(res) = resolution {
                ctx.metrics.record_window_closed(WindowCloseLabel::Early);
                log_biz_event(
                    "window_closed_early",
                    campaign.telegram_chat_id,
                    None,
                    Some(&campaign.id.0),
                    "resolved",
                );
                deliver_resolution_with_outbox(&bot, target, &ctx, &res, now).await;
            }
        }
        "safe_fallback" => {
            if let Some(expected_window_id) = cb.payload.get("window_id").and_then(Value::as_str)
                && let Ok(Some(open)) = storage.get_open_window(&cb.campaign_id).await
                && open.id.0 != expected_window_id
            {
                if let Some(msg_id) = callback_msg_id {
                    clear_inline_buttons(&bot, chat, msg_id).await;
                }
                let sent = send_plain(
                    &bot,
                    target,
                    "Эта карточка ставок относится к прошлому окну.",
                )
                .await?;
                schedule_error_cleanup(&bot, &ctx, chat, sent.id).await;
                return Ok(());
            }
            let t_res = Instant::now();
            let (fallback_text, resolution) = try_or_report!(
                ctx.coordinator
                    .choose_safe_fallback(&cb.campaign_id, user, now)
                    .await,
                bot,
                target,
                ctx
            );
            if resolution.is_some() {
                ctx.metrics
                    .record_turn_resolution(t_res.elapsed().as_secs_f64());
            }
            if let Some(msg_id) = callback_msg_id {
                set_disabled_result_button(&bot, chat, msg_id, "🛡 Безопасный вариант").await;
                schedule_service_cleanup(&bot, &ctx, chat, msg_id).await;
            }
            let mut text = format!(
                "Выбран безопасный вариант (без броска): {}",
                escape_html(&fallback_text)
            );
            if resolution.is_none()
                && let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                && cb
                    .payload
                    .get("window_id")
                    .and_then(Value::as_str)
                    .is_none_or(|expected| open_window.id.0 == expected)
            {
                let names = load_player_names(&ctx, &campaign.id).await;
                let waiting = format_waiting_summary(&open_window, &names);
                if !waiting.is_empty() {
                    let _ = write!(text, "\n{waiting}");
                }
            }
            send_html_chunked(&bot, target, &text).await?;
            if let Some(res) = resolution {
                ctx.metrics.record_window_closed(WindowCloseLabel::Early);
                log_biz_event(
                    "window_closed_early",
                    campaign.telegram_chat_id,
                    None,
                    Some(&campaign.id.0),
                    "resolved_safe_fallback",
                );
                deliver_resolution_with_outbox(&bot, target, &ctx, &res, now).await;
            }
        }
        "join_fighter" | "join_rogue" | "join_cleric" | "join_wizard" => {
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
                target
            );
            send_text_html(&bot, target, &format_hero_card(&sheet), None).await?;
        }
        "pause" => {
            try_or_report!(
                ctx.coordinator.pause_player(&cb.campaign_id, user).await,
                bot,
                target
            );
            let sent = send_plain(&bot, target, "Ты на паузе. Вернуться: /resume.").await?;
            schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
        }
        "vote" => {
            let Some(option_id) = cb.payload.get("option_id").and_then(Value::as_str) else {
                return Ok(());
            };
            ctx.metrics.record_vote_cast();
            let resolution = try_or_report!(
                ctx.coordinator
                    .cast_vote(&cb.campaign_id, user, option_id, now)
                    .await,
                bot,
                target,
                ctx
            );
            if let Some(res) = resolution {
                if let Some(msg_id) = callback_msg_id {
                    clear_inline_buttons(&bot, chat, msg_id).await;
                }
                deliver_resolution_with_outbox(&bot, target, &ctx, &res, now).await;
            } else {
                let mut text = "Голос учтен.".to_string();
                if let Ok(Some(open_window)) = storage.get_open_window(&campaign.id).await
                    && cb
                        .payload
                        .get("window_id")
                        .and_then(Value::as_str)
                        .is_none_or(|expected| open_window.id.0 == expected)
                {
                    let names = load_player_names(&ctx, &campaign.id).await;
                    let waiting = format_waiting_summary(&open_window, &names);
                    if !waiting.is_empty() {
                        let _ = write!(text, "\n{waiting}");
                    }
                }
                let sent = send_text_html(&bot, target, &text, None).await?;
                schedule_service_cleanup(&bot, &ctx, chat, sent.id).await;
            }
        }
        other => tracing::warn!("unknown callback action: {other}"),
    }
    Ok(())
}

async fn deliver_resolution_with_outbox(
    bot: &TgBot,
    target: ChatTarget,
    ctx: &Arc<BotContext>,
    res: &WindowResolution,
    now: u64,
) {
    let storage = &ctx.coordinator.storage;
    let payload_json = match serde_json::to_value(res) {
        Ok(val) => val,
        Err(err) => {
            tracing::warn!(window_id = %res.window_id.0, "serialize resolution for outbox: {err}");
            let _ = send_resolution_with_buttons(bot, target, ctx, res, now).await;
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
        // Lease the row for one retry interval so deadline_sweeper cannot race
        // with the in-flight delivery and send a duplicate.
        next_attempt_at_ms: now.saturating_add(delivery_retry_delay_ms(0)),
    };
    if let Err(err) = storage.enqueue_pending_delivery(&delivery).await {
        tracing::warn!(window_id = %res.window_id.0, "enqueue_pending_delivery: {err}");
    }
    match send_resolution_with_buttons(bot, target, ctx, res, now).await {
        Ok(()) => {
            if let Err(err) = storage.mark_delivery_succeeded(&res.window_id.0).await {
                tracing::warn!(window_id = %res.window_id.0, "mark_delivery_succeeded: {err}");
            }
        }
        Err(err) => {
            if is_chat_gone(&err) {
                tracing::warn!(
                    chat_id = target.chat_id.0,
                    window_id = %res.window_id.0,
                    "chat gone during delivery, marking chat left: {err}"
                );
                let _ = storage.mark_chat_left(target.chat_id.0).await;
            } else if is_topic_gone(&err) {
                tracing::warn!(
                    chat_id = target.chat_id.0,
                    campaign_id = %res.campaign_id.0,
                    window_id = %res.window_id.0,
                    "topic/write target unavailable during delivery, freezing campaign: {err}"
                );
                let _ = storage
                    .close_open_windows_for_campaign(&res.campaign_id)
                    .await;
                let _ = storage.mark_delivery_succeeded(&res.window_id.0).await;
            } else {
                tracing::warn!(
                    chat_id = target.chat_id.0,
                    window_id = %res.window_id.0,
                    "resolution delivery failed, queued for retry: {err}"
                );
                let next_at = now.saturating_add(delivery_retry_delay_ms(0));
                if let Err(mark_err) = storage
                    .mark_delivery_failed(&res.window_id.0, next_at)
                    .await
                {
                    tracing::warn!(window_id = %res.window_id.0, "mark_delivery_failed: {mark_err}");
                }
            }
        }
    }
}

async fn retry_pending_deliveries(bot: &TgBot, ctx: &Arc<BotContext>, now: u64) {
    let storage = &ctx.coordinator.storage;
    let due = match storage
        .list_due_deliveries(now, MAX_DELIVERY_ATTEMPTS, 20)
        .await
    {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!("list_due_deliveries: {err}");
            return;
        }
    };
    for delivery in due {
        let Ok(res) = serde_json::from_value::<WindowResolution>(delivery.payload_json) else {
            tracing::warn!(delivery_id = %delivery.id, "dropping corrupt pending delivery");
            let _ = storage.mark_delivery_succeeded(&delivery.id).await;
            continue;
        };
        let target = ChatTarget::from_db(delivery.chat_id, delivery.thread_id);
        match send_resolution_with_buttons(bot, target, ctx, &res, now).await {
            Ok(()) => {
                if let Err(err) = storage.mark_delivery_succeeded(&delivery.id).await {
                    tracing::warn!(delivery_id = %delivery.id, "mark_delivery_succeeded: {err}");
                }
                tracing::info!(
                    chat_id = delivery.chat_id,
                    delivery_id = %delivery.id,
                    attempts = delivery.attempts + 1,
                    "delivered queued resolution from outbox"
                );
            }
            Err(err) => {
                if is_chat_gone(&err) {
                    tracing::warn!(
                        chat_id = delivery.chat_id,
                        delivery_id = %delivery.id,
                        "chat gone during outbox retry, marking chat left: {err}"
                    );
                    let _ = storage.mark_chat_left(delivery.chat_id).await;
                } else if is_topic_gone(&err) {
                    tracing::warn!(
                        chat_id = delivery.chat_id,
                        campaign_id = %delivery.campaign_id.0,
                        delivery_id = %delivery.id,
                        "topic/write target unavailable during outbox retry, freezing campaign: {err}"
                    );
                    let _ = storage
                        .close_open_windows_for_campaign(&delivery.campaign_id)
                        .await;
                    let _ = storage.mark_delivery_succeeded(&delivery.id).await;
                } else {
                    let next_at = now.saturating_add(delivery_retry_delay_ms(delivery.attempts));
                    if let Err(mark_err) = storage.mark_delivery_failed(&delivery.id, next_at).await
                    {
                        tracing::warn!(delivery_id = %delivery.id, "mark_delivery_failed: {mark_err}");
                    }
                    tracing::warn!(
                        chat_id = delivery.chat_id,
                        delivery_id = %delivery.id,
                        attempts = delivery.attempts + 1,
                        "outbox retry failed: {err}"
                    );
                }
            }
        }
    }
}

async fn deadline_sweeper(bot: TgBot, ctx: Arc<BotContext>) {
    let mut ticker = tokio::time::interval(tokio::time::Duration::from_millis(SWEEP_INTERVAL_MS));
    loop {
        ticker.tick().await;
        let t0 = Instant::now();
        let now = now_ms();
        let storage = &ctx.coordinator.storage;
        if let Ok(pruned) = storage.prune_expired_callbacks(now).await
            && pruned > 0
        {
            tracing::debug!("pruned ui callbacks: {pruned}");
        }
        retry_pending_deliveries(&bot, &ctx, now).await;
        let resolutions = match ctx.coordinator.sweep_expired_windows(now).await {
            Ok(resolutions) => resolutions,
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
                ctx.metrics.record_sweeper_tick(t0.elapsed().as_secs_f64());
                continue;
            }
        };
        for res in &resolutions {
            let Ok(Some(campaign)) = storage.get_campaign(&res.campaign_id).await else {
                continue;
            };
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
                ChatTarget::from_db(campaign.telegram_chat_id, campaign.telegram_thread_id),
                &ctx,
                res,
                now,
            )
            .await;
        }
        ctx.metrics.record_sweeper_tick(t0.elapsed().as_secs_f64());
    }
}

pub async fn handle_my_chat_member(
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
        if let Err(err) = send_text_html(
            &bot,
            ChatTarget::from_db(update.chat.id.0, None),
            GROUP_JOIN_WELCOME,
            Some(welcome_keyboard(ctx.donate_url.as_deref())),
        )
        .await
        {
            tracing::debug!(
                chat_id = update.chat.id.0,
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

pub async fn run_polling(bot: TgBot, ctx: Arc<BotContext>) {
    if let Err(err) = bot.set_my_commands(Command::bot_commands()).await {
        tracing::warn!("set_my_commands: {err}");
    }
    tokio::spawn(deadline_sweeper(bot.clone(), ctx.clone()));
    tokio::spawn(announce_current_release(
        bot.clone(),
        ctx.coordinator.storage.clone(),
        ctx.metrics.clone(),
    ));

    let handler = dptree::entry()
        .branch(Update::filter_my_chat_member().endpoint(handle_my_chat_member))
        .branch(
            Update::filter_message()
                .filter_command::<Command>()
                .endpoint(handle_command),
        )
        .branch(Update::filter_message().endpoint(handle_reply_action))
        .branch(Update::filter_edited_message().endpoint(handle_reply_action))
        .branch(Update::filter_callback_query().endpoint(handle_callback));

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![ctx])
        .build()
        .dispatch()
        .await;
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
    fn format_hero_card_renders_stats_and_inventory() {
        let sheet = dnd_rules::pregens::build_pregen(
            PregenArchetype::Rogue,
            dnd_domain::model::CharacterId("c-1".into()),
            CampaignId("camp-1".into()),
            UserId(1),
        );
        let card = format_hero_card(&sheet);
        assert!(card.starts_with("<b>Герой: "));
        assert!(card.contains("HP "));
        assert!(card.contains("AC "));
        assert!(card.contains("СИЛ "));
        assert!(card.contains("ХАР "));
        assert!(card.contains("Снаряжение: "));
        assert!(!card.contains('ё'));
        assert!(!card.contains('—'));
    }

    #[test]
    fn chunk_respects_max_chars() {
        let text = "alpha beta gamma delta epsilon zeta";
        for max in 1..=20 {
            for chunk in chunk_message(text, max) {
                assert!(chunk.chars().count() <= max);
            }
        }
        assert_eq!(chunk_message("", 5), Vec::<String>::new());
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
    fn transition_has_one_action_invitation_and_uses_only_the_player_intro() {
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
            next_scene_intro: Some("Впереди ниша & лестница.".into()),
            summary: None,
        };
        let text = format_resolution(&result);
        assert!(text.contains("Вы сворачиваете под арку.\n\nВпереди ниша &amp; лестница."));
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
            without_turn_invitation("Дозорный опускает копьё. Что делаешь?"),
            "Дозорный опускает копьё.",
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
            }),
        };

        let board = format_scoreboard(&window, &names);
        assert!(board.contains("Торин: проголосовал: Мост"));
        assert!(board.contains("Лира: ждем голос"));
        assert!(board.contains("Бран: на паузе (пропущено: 2)"));

        let waiting = format_waiting_summary(&window, &names);
        assert_eq!(
            waiting,
            "Проголосовали: Торин · Ждем: Лира · На паузе: Бран"
        );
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
                        stakes: None,
                        confirmed: false,
                        locked_roll: None,
                        ready: false,
                    },
                ),
                (UserId(3), PlayerSlotState::Pending),
            ]),
            vote: None,
        };

        let waiting = format_waiting_summary(&window, &names);
        assert_eq!(waiting, "Готовы: Торин · Ждем: Лира, Бран");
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
        assert!(with_link.contains("закончился баланс"));
        assert!(with_link.contains("https://example.com/pay?a=1&amp;b=2"));

        let without_link_alert = format_billing_exhausted_html(None, true);
        assert!(without_link_alert.contains("администратор уже уведомлен"));

        let without_link_no_alert = format_billing_exhausted_html(None, false);
        assert!(!without_link_no_alert.contains("администратор уже уведомлен"));
    }

    #[test]
    fn format_generation_progress_rotates_clean_quips() {
        let first = format_generation_progress(0, 0);
        let second = format_generation_progress(1, 0);
        assert!(first.contains("Генерирую новое приключение..."));
        assert_ne!(first, second);
        for quip in GENERATION_PROGRESS_QUIPS {
            assert!(!quip.contains('ё'));
            assert!(!quip.contains('—'));
        }
    }
}
