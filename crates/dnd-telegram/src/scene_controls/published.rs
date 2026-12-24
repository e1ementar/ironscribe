//! Quick actions attached to a specific published Telegram post.

use super::{answer_toast, scene_input_from_state};
use crate::TgBot;
use crate::bot::{BotContext, SHARED_BUTTON_USER, now_ms, short_token, stakes_buttons};
use crate::delivery::callback_expiry_for_window;
use crate::render::{escape_html, friendly_error_message};
use crate::target::{ChatTarget, send_text_html_reply};
use dnd_domain::memory::{EntryKind, EpistemicEntry, EpistemicStatus};
use dnd_domain::model::{CharacterSheet, UserId};
use dnd_domain::scenario::{SceneId, SceneKind};
use dnd_domain::window::{ActionWindow, PlayerSlotState, WindowKind, WindowStatus};
use dnd_engine::coordinator::{EngineError, SubmitOutcome};
use dnd_engine::scene_actions::{
    FreshLeadFact, SceneAction, SceneActionCategory, SceneActionInput, SceneActionValidation,
    build_scene_actions, partition_scene_actions, validate_scene_action_click,
};
use dnd_storage::UiCallback;
use serde::{Deserialize, Serialize};
use serde_json::json;
use teloxide::types::{CallbackQuery, InlineKeyboardButton, InlineKeyboardMarkup, MessageId};

#[cfg(test)]
mod tests;

const ACTION_PREFIX: &str = "sa:p:";
const MORE_PREFIX: &str = "sm:p:";
const STAKES_PREFIX: &str = "sa:s:";

#[derive(Serialize, Deserialize)]
struct PublishedMenu {
    window_id: String,
    scene_id: String,
    shared_count: usize,
    actions: Vec<SceneAction>,
    lead_id: Option<String>,
}

fn contextual_input(
    window: &ActionWindow,
    party: &[CharacterSheet],
    kind: SceneKind,
) -> SceneActionInput {
    let mut input = scene_input_from_state(window, party);
    // Character inventories do not carry a public visibility flag or reliable charges.
    input.items.clear();
    let inspect = input.primary_paths.into_iter().next();
    let paths: &[(&str, &str, &str)] = match kind {
        SceneKind::Social => &[
            (
                "ask",
                "Расспросить",
                "Расспрашиваю собеседников о том, что здесь произошло.",
            ),
            (
                "offer",
                "Предложить помощь",
                "Спрашиваю, нужна ли присутствующим помощь.",
            ),
        ],
        SceneKind::Combat | SceneKind::BossFinale => &[
            (
                "cover",
                "Искать укрытие",
                "Ищу укрытие от противников поблизости.",
            ),
            (
                "threat",
                "Оценить угрозу",
                "Пытаюсь понять, откуда исходит главная угроза.",
            ),
        ],
        SceneKind::Chase => &[(
            "shortcut",
            "Искать срез",
            "Ищу короткий путь, чтобы сократить расстояние в погоне.",
        )],
        SceneKind::Heist => &[(
            "sneak",
            "Красться дальше",
            "Продвигаюсь дальше, стараясь остаться незамеченным.",
        )],
        SceneKind::Rest => &[(
            "watch",
            "Держать дозор",
            "Встаю на дозор, пока остальные отдыхают.",
        )],
        SceneKind::Explore => &[(
            "advance",
            "Идти дальше",
            "Осторожно продвигаюсь дальше и слежу за обстановкой.",
        )],
    };
    input.primary_paths = paths
        .iter()
        .map(|(id, label, text)| FreshLeadFact {
            lead_id: (*id).into(),
            label: (*label).into(),
            effect_tag: (*id).into(),
            action_text: (*text).into(),
            one_shot: false,
            no_risk: false,
            condition_version: 1,
        })
        .chain(inspect)
        .collect();
    input
}

async fn load_input(
    ctx: &BotContext,
    window: &ActionWindow,
    party: &[CharacterSheet],
) -> Option<SceneActionInput> {
    let graph = ctx
        .coordinator
        .scenario_for_campaign(&window.campaign_id)
        .await
        .ok()?;
    let scene = graph.scenes.get(&SceneId(window.scene_id.clone()))?;
    Some(contextual_input(window, party, scene.kind))
}

fn button(token: &str, index: usize, action: &SceneAction) -> InlineKeyboardButton {
    let short: String = action
        .label
        .split_whitespace()
        .take(2)
        .map(|word| word.trim_end_matches(':'))
        .collect::<Vec<_>>()
        .join(" ");
    let label = crate::render::truncate_preview(&short.replace('ё', "е").replace('Ё', "Е"), 22);
    InlineKeyboardButton::callback(label, format!("{ACTION_PREFIX}{token}:{index}"))
}

async fn public_lead(
    ctx: &BotContext,
    window: &ActionWindow,
    matches: impl Fn(&EpistemicEntry) -> bool,
) -> Option<EpistemicEntry> {
    ctx.coordinator
        .storage
        .get_latest_episode_summary(&window.campaign_id)
        .await
        .ok()??
        .entries
        .into_iter()
        .rev()
        .find(|entry| {
            entry.status == EpistemicStatus::ObservedFact
                && entry.pinned
                && !entry.resolved
                && !entry.contested
                && matches!(entry.kind, EntryKind::Intel | EntryKind::Lead)
                && !entry.text.trim().is_empty()
                && matches(entry)
        })
}

fn add_public_lead(input: &mut SceneActionInput, entry: &EpistemicEntry) {
    input.fresh_leads.push(FreshLeadFact {
        lead_id: format!("l{}", dnd_storage::short_window_hash(&entry.id)),
        label: "Проверить улику".into(),
        effect_tag: "check_lead".into(),
        action_text: format!("Проверяю открытую зацепку: {}", entry.text),
        one_shot: false,
        no_risk: false,
        condition_version: 1,
    });
}

pub(crate) async fn publish_keyboard(
    ctx: &BotContext,
    window: &ActionWindow,
    party: &[CharacterSheet],
    public_html: Option<&str>,
) -> Option<InlineKeyboardMarkup> {
    if window.kind != WindowKind::Action
        || window.status != WindowStatus::Open
        || now_ms() >= window.deadline_ms
    {
        return None;
    }
    let mut input = load_input(ctx, window, party).await?;
    let lead_id = if let Some(html) = public_html
        && let Some(entry) = public_lead(ctx, window, |entry| {
            html.contains(&escape_html(&entry.text))
        })
        .await
    {
        add_public_lead(&mut input, &entry);
        Some(entry.id)
    } else {
        None
    };
    let part = partition_scene_actions(None, build_scene_actions(&input));
    let shared_count = usize::from(part.urgent_defense.is_some()) + part.shared_top.len();
    let menu = PublishedMenu {
        window_id: window.id.0.clone(),
        scene_id: window.scene_id.clone(),
        shared_count,
        lead_id,
        actions: part
            .urgent_defense
            .into_iter()
            .chain(part.shared_top)
            .chain(part.more_menu)
            .collect(),
    };
    let token = short_token();
    ctx.coordinator
        .storage
        .put_ui_callback(&UiCallback {
            token: token.clone(),
            campaign_id: window.campaign_id.clone(),
            user_id: SHARED_BUTTON_USER,
            action_kind: "scene_menu".into(),
            payload: serde_json::to_value(&menu).ok()?,
            expires_at_ms: callback_expiry_for_window(window, now_ms()),
        })
        .await
        .ok()?;
    let mut buttons = menu.actions[..menu.shared_count]
        .iter()
        .enumerate()
        .map(|(i, action)| button(&token, i, action))
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    if menu
        .actions
        .first()
        .is_some_and(|action| action.urgent_defense)
    {
        rows.push(vec![buttons.remove(0)]);
    }
    if !buttons.is_empty() {
        rows.push(buttons);
    }
    if menu.actions.len() > menu.shared_count {
        rows.push(vec![InlineKeyboardButton::callback(
            "Еще",
            format!("{MORE_PREFIX}{token}"),
        )]);
    }
    Some(InlineKeyboardMarkup::new(rows))
}

fn can_use(action: &SceneAction, user: UserId, input: &SceneActionInput) -> bool {
    validate_scene_action_click(action, user, action.condition_version, input)
        == SceneActionValidation::Ok
        && !(action.category == SceneActionCategory::AllyPlan
            && action.source_id.starts_with(&format!("plan:{}:", user.0)))
}

#[allow(clippy::too_many_lines)]
pub(super) async fn handle_callback(
    bot: &TgBot,
    q: &CallbackQuery,
    ctx: &BotContext,
    data: &str,
    user: UserId,
) -> bool {
    let request = if let Some(token) = data.strip_prefix(MORE_PREFIX) {
        Some((token, None, false))
    } else if let Some((token, index)) = data
        .strip_prefix(ACTION_PREFIX)
        .and_then(|s| s.split_once(':'))
    {
        index
            .parse::<usize>()
            .ok()
            .map(|index| (token, Some(index), false))
    } else {
        data.strip_prefix(STAKES_PREFIX)
            .and_then(|s| s.split_once(':'))
            .and_then(|(token, branch)| {
                branch
                    .parse::<usize>()
                    .ok()
                    .map(|branch| (token, Some(branch), true))
            })
    };
    let Some((token, index, stakes_view)) = request else {
        return false;
    };
    let Some(msg) = q.message.as_ref().and_then(|msg| msg.regular_message()) else {
        answer_toast(bot, ctx, q, "Откройте актуальный пост сцены.", false).await;
        return true;
    };
    let target = ChatTarget::from_message(msg);
    let storage = &ctx.coordinator.storage;
    let now = now_ms();
    let (Ok(Some(cb)), Ok(Some(campaign))) = (
        storage.get_ui_callback(token, now).await,
        storage.get_campaign_by_chat(target.chat_id.0).await,
    ) else {
        answer_toast(bot, ctx, q, "Откройте актуальный пост сцены.", false).await;
        return true;
    };
    if cb.campaign_id != campaign.id || campaign.telegram_thread_id != target.thread_id_i32() {
        answer_toast(
            bot,
            ctx,
            q,
            "Эта кнопка относится к другой партии или теме.",
            false,
        )
        .await;
        return true;
    }
    let Ok(Some(window)) = storage.get_open_window(&campaign.id).await else {
        answer_toast(bot, ctx, q, "Этот ход уже закрыт.", false).await;
        return true;
    };
    if window.status != WindowStatus::Open
        || now >= window.deadline_ms
        || window.kind != WindowKind::Action
    {
        answer_toast(bot, ctx, q, "Этот ход уже закрыт.", false).await;
        return true;
    }
    if stakes_view {
        show_stakes(bot, q, ctx, user, &cb, &window, index == Some(1)).await;
        return true;
    }
    let Ok(menu) = serde_json::from_value::<PublishedMenu>(cb.payload) else {
        return false;
    };
    if cb.action_kind != "scene_menu"
        || menu.window_id != window.id.0
        || menu.scene_id != window.scene_id
    {
        answer_toast(bot, ctx, q, "Эта кнопка от прошлого хода.", false).await;
        return true;
    }
    let Some(slot) = window.slots.get(&user) else {
        answer_toast(bot, ctx, q, "Вы не участвуете в текущей партии.", false).await;
        return true;
    };
    let Ok(party) = storage.list_characters(&campaign.id).await else {
        answer_toast(
            bot,
            ctx,
            q,
            "Не удалось проверить действие. Попробуйте еще раз.",
            false,
        )
        .await;
        return true;
    };
    let Some(mut input) = load_input(ctx, &window, &party).await else {
        answer_toast(bot, ctx, q, "Эта сцена недоступна.", false).await;
        return true;
    };
    if let Some(lead_id) = &menu.lead_id
        && let Some(entry) = public_lead(ctx, &window, |entry| &entry.id == lead_id).await
    {
        add_public_lead(&mut input, &entry);
    }
    let current = build_scene_actions(&input);
    let available =
        |action: &SceneAction| can_use(action, user, &input) && current.contains(action);
    if let Some(index) = index {
        let Some(action) = menu.actions.get(index) else {
            answer_toast(bot, ctx, q, "Это действие недоступно.", false).await;
            return true;
        };
        let validity = validate_scene_action_click(action, user, action.condition_version, &input);
        if validity != SceneActionValidation::Ok {
            answer_toast(bot, ctx, q, validity.user_message_ru(), false).await;
        } else if !available(action) {
            answer_toast(bot, ctx, q, "Эта возможность больше недоступна.", false).await;
        } else if !matches!(slot, PlayerSlotState::Pending) {
            answer_toast(bot, ctx, q, "У вас уже есть заявка на этот ход.", false).await;
        } else {
            let hero = party
                .iter()
                .find(|hero| hero.owner == user)
                .map_or("Герой", |hero| hero.name.as_str());
            submit(bot, q, ctx, target, msg.id, &window, user, hero, action).await;
        }
    } else {
        let rows: Vec<_> = menu
            .actions
            .iter()
            .enumerate()
            .skip(menu.shared_count)
            .filter(|(_, action)| available(action))
            .map(|(index, action)| vec![button(token, index, action)])
            .collect();
        if rows.is_empty() {
            answer_toast(bot, ctx, q, "Дополнительных действий сейчас нет.", false).await;
        } else {
            answer_toast(bot, ctx, q, "Дополнительные действия", false).await;
            let _ = send_text_html_reply(
                bot,
                &ctx.metrics,
                target,
                "<b>Дополнительные действия</b>",
                Some(InlineKeyboardMarkup::new(rows)),
                Some(msg.id),
            )
            .await;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
async fn submit(
    bot: &TgBot,
    q: &CallbackQuery,
    ctx: &BotContext,
    target: ChatTarget,
    reply: MessageId,
    window: &ActionWindow,
    user: UserId,
    hero: &str,
    action: &SceneAction,
) {
    answer_toast(bot, ctx, q, "Проверяем действие…", false).await;
    let (action_rev, stakes) = match ctx
        .coordinator
        .submit_scene_action(
            &window.campaign_id,
            &window.id,
            user,
            action.action_text.clone(),
            now_ms(),
        )
        .await
    {
        Ok(SubmitOutcome::ActionRecorded {
            action_rev, stakes, ..
        }) => (action_rev, stakes),
        Err(EngineError::QuickActionSlotTaken) => return,
        result => {
            let text = result.err().map_or_else(
                || "Не удалось принять действие.".to_owned(),
                |error| friendly_error_message(&error.to_string()).to_owned(),
            );
            let _ = send_text_html_reply(
                bot,
                &ctx.metrics,
                target,
                &escape_html(&text),
                None,
                Some(reply),
            )
            .await;
            return;
        }
    };
    let Ok(keyboard) = confirmation_keyboard(ctx, window, user, action_rev, reply, &stakes).await
    else {
        let _ = ctx
            .coordinator
            .cancel_unconfirmed_action(
                &window.campaign_id,
                &window.id,
                user,
                Some(action_rev),
                Some(0),
                now_ms(),
            )
            .await;
        let _ = send_text_html_reply(
            bot,
            &ctx.metrics,
            target,
            "Не удалось открыть карточку. Попробуйте еще раз.",
            None,
            Some(reply),
        )
        .await;
        return;
    };
    let mut text = format!(
        "<b>{}</b> · Заявка принята\n{}",
        escape_html(hero),
        escape_html(&action.action_text)
    );
    if stakes.requires_roll() {
        text.push_str("\nОткройте условия перед подтверждением.");
    }
    let _ = send_text_html_reply(
        bot,
        &ctx.metrics,
        target,
        &text,
        Some(keyboard),
        Some(reply),
    )
    .await;
}

async fn confirmation_keyboard(
    ctx: &BotContext,
    window: &ActionWindow,
    user: UserId,
    action_rev: u32,
    reply: MessageId,
    stakes: &dnd_domain::window::StakesProposal,
) -> dnd_storage::Result<InlineKeyboardMarkup> {
    let expiry = callback_expiry_for_window(window, now_ms());
    let controls = stakes_buttons(
        ctx,
        &window.campaign_id,
        &window.id,
        user,
        action_rev,
        reply,
        stakes,
        expiry,
        true,
    )
    .await?;
    if !stakes.requires_roll() {
        return Ok(InlineKeyboardMarkup::new(vec![controls]));
    }
    let token = short_token();
    ctx.coordinator
        .storage
        .put_ui_callback(&UiCallback {
            token: token.clone(),
            campaign_id: window.campaign_id.clone(),
            user_id: user,
            action_kind: "scene_stakes".into(),
            expires_at_ms: expiry,
            payload: json!({"window_id": window.id.0, "action_rev": action_rev}),
        })
        .await?;
    let mut previews = vec![InlineKeyboardButton::callback(
        "Цена риска",
        format!("{STAKES_PREFIX}{token}:0"),
    )];
    if controls.len() > 1 {
        previews.push(InlineKeyboardButton::callback(
            "Условия обхода",
            format!("{STAKES_PREFIX}{token}:1"),
        ));
    }
    Ok(InlineKeyboardMarkup::new(vec![previews, controls]))
}

async fn show_stakes(
    bot: &TgBot,
    q: &CallbackQuery,
    ctx: &BotContext,
    user: UserId,
    cb: &UiCallback,
    window: &ActionWindow,
    safe: bool,
) {
    if cb.user_id != user || cb.action_kind != "scene_stakes" {
        answer_toast(
            bot,
            ctx,
            q,
            "Эта карточка принадлежит другому игроку.",
            false,
        )
        .await;
        return;
    }
    if cb.payload["window_id"] == window.id.0
        && let Some(PlayerSlotState::ActionRecorded {
            stakes: Some(stakes),
            action_rev,
            source_message_id: 0,
            ready: false,
            ..
        }) = window.slots.get(&user)
        && cb.payload["action_rev"] == *action_rev
    {
        let text = if safe {
            stakes.safe_fallback.clone()
        } else if stakes.failure_cost.trim().is_empty() {
            format!(
                "DC {}. Конкретное последствие провала не указано.",
                stakes.dc.unwrap_or_default()
            )
        } else {
            format!(
                "DC {}\n{}",
                stakes.dc.unwrap_or_default(),
                stakes.failure_cost
            )
        };
        answer_toast(bot, ctx, q, &text, true).await;
    } else {
        answer_toast(bot, ctx, q, "Эта карточка устарела.", false).await;
    }
}
