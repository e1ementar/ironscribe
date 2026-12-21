//! Typed separation between private/ephemeral HTML payloads and safe public group fallbacks.
//!
//! `PrivateHtml` intentionally does not implement `Deref<Target = str>` or `AsRef<str>`,
//! so private payloads cannot be accidentally passed to `send_text_html`. Group fallback
//! delivery requires an explicitly constructed [`PublicFallbackHtml`].

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use dnd_domain::model::CharacterSheet;
use dnd_telemetry::Metrics;
use teloxide::RequestError;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardMarkup, MessageId, ParseMode, UserId};
use tg_raw::{
    BotApi10Ext as _, EditEphemeralMessageTextSetters as _, EphemeralMessageId,
    EphemeralMessageParameters, SendEphemeralMessageSetters as _, SendRichMessageSetters as _,
    TableSpec,
};

use crate::TgBot;
use crate::target::{ChatTarget, send_text_html};

/// HTML payload intended only for ephemeral delivery or a private DM.
#[derive(Clone)]
pub struct PrivateHtml(String);

impl std::fmt::Debug for PrivateHtml {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateHtml([REDACTED])")
    }
}

impl PrivateHtml {
    /// Wrap HTML that must not fall back directly into a public group chat.
    #[must_use]
    pub fn new(html: String) -> Self {
        Self(html)
    }

    fn as_str(&self) -> &str {
        &self.0
    }
}

/// Explicitly approved HTML payload safe to send into a public group chat on fallback.
#[derive(Debug, Clone)]
pub struct PublicFallbackHtml(String);

impl PublicFallbackHtml {
    /// Render a public group fallback strictly from a [`CharacterSheet`], preventing
    /// private secrets or DM notes from entering the fallback type.
    #[must_use]
    pub fn from_public_character_sheet(
        sheet: &CharacterSheet,
        render: fn(&CharacterSheet) -> String,
    ) -> Self {
        Self(render(sheet))
    }

    /// Wrap a static public notice safe for group visibility.
    #[must_use]
    pub fn static_notice(notice_html: &'static str) -> Self {
        Self(notice_html.to_owned())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

const EPHEMERAL_PANEL_CACHE_CAP: usize = 2048;

/// Kind of in-place editable Bot API 10.5 ephemeral panel tracked per `(chat_id, user_id)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EphemeralPanelKind {
    Details(String),
    SceneMenu,
}

/// Outcome of attempting an in-place Bot API 10.5 `editEphemeralMessageText` call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EphemeralEditOutcome {
    /// Updated in place (or Telegram reported `MessageNotModified`).
    Edited,
    /// Ephemeral ID is gone/invalid: caller may clear it with `take_if` and send a fresh panel.
    Stale,
    /// Rate limit (`429`) or transient network error: keep the tracked ID and do not resend.
    Transient,
}

type EphemeralPanelKey = (i64, u64, EphemeralPanelKind);

#[derive(Debug, Default)]
struct EphemeralPanelState {
    map: HashMap<EphemeralPanelKey, EphemeralMessageId>,
    order: VecDeque<EphemeralPanelKey>,
}

/// Bounded FIFO tracker mapping `(chat_id, receiver_user_id, kind)` to the latest
/// Bot API 10.5 `EphemeralMessageId` for in-place `editEphemeralMessageText` /
/// `deleteEphemeralMessage` updates.
#[derive(Debug, Default)]
pub struct EphemeralPanelTracker {
    state: Mutex<EphemeralPanelState>,
}

impl EphemeralPanelTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn get(
        &self,
        chat_id: i64,
        receiver_uid: u64,
        kind: &EphemeralPanelKind,
    ) -> Option<EphemeralMessageId> {
        let guard = self.state.lock().ok()?;
        guard
            .map
            .get(&(chat_id, receiver_uid, kind.clone()))
            .copied()
    }

    pub fn put(
        &self,
        chat_id: i64,
        receiver_uid: u64,
        kind: EphemeralPanelKind,
        ephemeral_id: EphemeralMessageId,
    ) {
        let Ok(mut guard) = self.state.lock() else {
            return;
        };
        let key = (chat_id, receiver_uid, kind);
        if let std::collections::hash_map::Entry::Occupied(mut entry) = guard.map.entry(key.clone())
        {
            entry.insert(ephemeral_id);
            return;
        }
        while guard.map.len() >= EPHEMERAL_PANEL_CACHE_CAP {
            let Some(oldest) = guard.order.pop_front() else {
                break;
            };
            guard.map.remove(&oldest);
        }
        guard.map.insert(key.clone(), ephemeral_id);
        guard.order.push_back(key);
    }

    #[must_use]
    pub fn take(
        &self,
        chat_id: i64,
        receiver_uid: u64,
        kind: &EphemeralPanelKind,
    ) -> Option<EphemeralMessageId> {
        let mut guard = self.state.lock().ok()?;
        let key = (chat_id, receiver_uid, kind.clone());
        let removed = guard.map.remove(&key);
        if removed.is_some() {
            guard.order.retain(|k| k != &key);
        }
        removed
    }

    /// Compare-and-remove: deletes the tracked ID only when it still equals `expected_id`,
    /// preventing a stale failed edit from evicting a newer live panel stored concurrently.
    pub fn take_if(
        &self,
        chat_id: i64,
        receiver_uid: u64,
        kind: &EphemeralPanelKind,
        expected_id: EphemeralMessageId,
    ) -> bool {
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        let key = (chat_id, receiver_uid, kind.clone());
        if guard.map.get(&key).copied() == Some(expected_id) {
            guard.map.remove(&key);
            guard.order.retain(|k| k != &key);
            true
        } else {
            false
        }
    }
}

/// Send an ephemeral Bot API 10.5 message to `receiver_uid` with strict non-ephemeral cleanup
/// and a typed [`PublicFallbackHtml`] fallback.
///
/// Returns `(fallback_regular_message_id, sent_ephemeral_message_id)`.
#[allow(clippy::too_many_arguments)]
pub async fn send_ephemeral_with_public_fallback_tracked(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    receiver_uid: u64,
    private_html: &PrivateHtml,
    public_fallback: &PublicFallbackHtml,
    private_kb: InlineKeyboardMarkup,
    public_fallback_kb: InlineKeyboardMarkup,
) -> (Option<MessageId>, Option<EphemeralMessageId>) {
    let started = Instant::now();
    let params = EphemeralMessageParameters::for_user(UserId(receiver_uid));
    let mut req = bot
        .send_ephemeral_message(params, private_html.as_str().to_owned())
        .chat_id(target.chat_id)
        .parse_mode(ParseMode::Html)
        .reply_markup(private_kb);
    if let Some(thread_id) = target.thread_id {
        req = req.message_thread_id(thread_id);
    }
    let res = req.unobserved().send().await;
    let elapsed = started.elapsed().as_secs_f64();
    match res {
        Ok(sent) if sent.is_ephemeral() => {
            metrics.record_tg_api("sendEphemeralMessage", true, elapsed, false);
            return (None, sent.ephemeral_message_id);
        }
        Ok(non_ephemeral) => {
            // Defense-in-depth: if a server/proxy ignored ephemeral_message_parameters and returned
            // a real group message, delete it immediately before posting the approved fallback.
            if non_ephemeral.message_id.0 > 0
                && let Err(del_err) = crate::observe_tg(
                    metrics,
                    "deleteMessage",
                    bot.delete_message(target.chat_id, non_ephemeral.message_id)
                        .send(),
                )
                .await
            {
                tracing::warn!(error = %del_err, "failed to delete unexpected non-ephemeral message");
            }
            metrics.record_tg_api("sendEphemeralMessage", false, elapsed, false);
        }
        Err(err) => {
            let is_429 = matches!(err.request_error, RequestError::RetryAfter(_));
            metrics.record_tg_api("sendEphemeralMessage", false, elapsed, is_429);
        }
    }
    let fb_id = send_text_html(
        bot,
        metrics,
        target,
        public_fallback.as_str(),
        Some(public_fallback_kb),
    )
    .await
    .ok()
    .map(|m| m.id);
    (fb_id, None)
}

/// Send an ephemeral Bot API 10.5 message to `receiver_uid` with strict non-ephemeral cleanup
/// and a typed [`PublicFallbackHtml`] fallback.
///
/// Returns `Some(MessageId)` only when a regular public fallback message was posted and should
/// be scheduled for auto-cleanup.
#[allow(clippy::too_many_arguments)]
pub async fn send_ephemeral_with_public_fallback(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    receiver_uid: u64,
    private_html: &PrivateHtml,
    public_fallback: &PublicFallbackHtml,
    private_kb: InlineKeyboardMarkup,
    public_fallback_kb: InlineKeyboardMarkup,
) -> Option<MessageId> {
    send_ephemeral_with_public_fallback_tracked(
        bot,
        metrics,
        target,
        receiver_uid,
        private_html,
        public_fallback,
        private_kb,
        public_fallback_kb,
    )
    .await
    .0
}

/// Attempts an in-place Bot API 10.5 `editEphemeralMessageText` call.
///
/// Distinguishes `Edited` (including `MessageNotModified`), `Stale` (API error indicating
/// the panel is gone/invalid), and `Transient` (`429` or network error so callers do not
/// drop tracking or trigger duplicate sends under rate limiting).
pub async fn try_edit_ephemeral_text(
    bot: &TgBot,
    metrics: &Metrics,
    chat_id: teloxide::types::ChatId,
    receiver_uid: u64,
    ephemeral_id: EphemeralMessageId,
    private_html: &PrivateHtml,
    kb: Option<InlineKeyboardMarkup>,
) -> EphemeralEditOutcome {
    let started = Instant::now();
    let mut req = bot
        .edit_ephemeral_message_text(chat_id, UserId(receiver_uid), ephemeral_id)
        .text(private_html.as_str().to_owned())
        .parse_mode(ParseMode::Html);
    if let Some(markup) = kb {
        req = req.reply_markup(markup);
    }
    let res = req.unobserved().send().await;
    let elapsed = started.elapsed().as_secs_f64();
    match res {
        Ok(_) => {
            metrics.record_tg_api("editEphemeralMessageText", true, elapsed, false);
            EphemeralEditOutcome::Edited
        }
        Err(err) => {
            if matches!(
                err.request_error,
                RequestError::Api(teloxide::ApiError::MessageNotModified)
            ) {
                metrics.record_tg_api("editEphemeralMessageText", true, elapsed, false);
                return EphemeralEditOutcome::Edited;
            }
            let msg = err.request_error.to_string().to_ascii_lowercase();
            if msg.contains("message is not modified") {
                metrics.record_tg_api("editEphemeralMessageText", true, elapsed, false);
                return EphemeralEditOutcome::Edited;
            }
            let is_429 = matches!(err.request_error, RequestError::RetryAfter(_));
            metrics.record_tg_api("editEphemeralMessageText", false, elapsed, is_429);
            tracing::debug!(error = %err.request_error, "editEphemeralMessageText failed");
            if matches!(err.request_error, RequestError::Api(_)) {
                EphemeralEditOutcome::Stale
            } else {
                EphemeralEditOutcome::Transient
            }
        }
    }
}

/// Best-effort Bot API 10.5 `deleteEphemeralMessage` call.
pub async fn try_delete_ephemeral(
    bot: &TgBot,
    metrics: &Metrics,
    chat_id: teloxide::types::ChatId,
    receiver_uid: u64,
    ephemeral_id: EphemeralMessageId,
) -> bool {
    let started = Instant::now();
    let res = bot
        .delete_ephemeral_message(chat_id, UserId(receiver_uid), ephemeral_id)
        .unobserved()
        .send()
        .await;
    let elapsed = started.elapsed().as_secs_f64();
    match res {
        Ok(_) => {
            metrics.record_tg_api("deleteEphemeralMessage", true, elapsed, false);
            true
        }
        Err(err) => {
            let is_429 = matches!(err.request_error, RequestError::RetryAfter(_));
            metrics.record_tg_api("deleteEphemeralMessage", false, elapsed, is_429);
            tracing::debug!(error = %err.request_error, "deleteEphemeralMessage failed");
            false
        }
    }
}

const RICH_ERROR_THRESHOLD: u32 = 3;
const RICH_CIRCUIT_OPEN_SECS: u64 = 15 * 60;
const RICH_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

static RICH_CONSECUTIVE_ERRORS: AtomicU32 = AtomicU32::new(0);
static RICH_DISABLED_UNTIL_UNIX: AtomicU64 = AtomicU64::new(0);

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn rich_circuit_open_at(now_secs: u64) -> bool {
    let until = RICH_DISABLED_UNTIL_UNIX.load(Ordering::Relaxed);
    until != 0 && now_secs < until
}

fn note_rich_success() {
    RICH_CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
}

fn note_rich_api_failure_at(now_secs: u64) {
    let prev = RICH_CONSECUTIVE_ERRORS.fetch_add(1, Ordering::Relaxed);
    if prev + 1 >= RICH_ERROR_THRESHOLD {
        RICH_DISABLED_UNTIL_UNIX.store(
            now_secs.saturating_add(RICH_CIRCUIT_OPEN_SECS),
            Ordering::Relaxed,
        );
        RICH_CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
    }
}

fn is_chat_specific_api_error(err: &RequestError) -> bool {
    let lower = err.to_string().to_ascii_lowercase();
    lower.contains("chat not found")
        || lower.contains("bot was blocked")
        || lower.contains("bot was kicked")
        || lower.contains("user is deactivated")
        || lower.contains("message thread not found")
        || lower.contains("topic_closed")
        || lower.contains("topic closed")
        || lower.contains("not enough rights")
        || lower.contains("have no rights")
}

/// Outcome of attempting to send a Bot API 10.5 Rich Message (`TableSpec`).
#[derive(Debug)]
pub enum RichSendOutcome {
    /// Delivered as an ephemeral message (no group message to clean up).
    SentEphemeral,
    /// Delivered as a regular message that may need auto-cleanup.
    SentRegular(MessageId),
    /// Definite Bot API rejection (`RequestError::Api`): caller should fall back to HTML.
    FallbackToHtml,
}

/// Send a [`TableSpec`] as a Bot API 10.5 Rich Message (ephemeral in groups when `ephemeral_for`
/// is set), guarded by a 15-minute circuit breaker that opens after 3 consecutive API rejections.
///
/// Only definite `RequestError::Api` errors trigger HTML fallback; network/timeout/`429` errors
/// are returned directly so callers do not post duplicate status messages.
pub async fn try_send_rich_table(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    ephemeral_for: Option<u64>,
    spec: &TableSpec,
) -> Result<RichSendOutcome, RequestError> {
    if rich_circuit_open_at(unix_now_secs()) {
        return Ok(RichSendOutcome::FallbackToHtml);
    }
    let mut req = bot
        .send_rich_message(spec.to_rich_message())
        .chat_id(target.chat_id)
        .timeout(RICH_REQUEST_TIMEOUT);
    if let Some(tid) = target.thread_id {
        req = req.message_thread_id(tid);
    }
    if let Some(uid) = ephemeral_for {
        req = req.ephemeral_message_parameters(EphemeralMessageParameters::for_user(UserId(uid)));
    }
    let started = Instant::now();
    let res = req.unobserved().await;
    let elapsed = started.elapsed().as_secs_f64();
    match res {
        Ok(sent) => {
            note_rich_success();
            metrics.record_tg_api("sendRichMessage", true, elapsed, false);
            if sent.is_ephemeral() || sent.message_id.0 <= 0 {
                Ok(RichSendOutcome::SentEphemeral)
            } else {
                Ok(RichSendOutcome::SentRegular(sent.message_id))
            }
        }
        Err(err) if matches!(err.request_error, RequestError::Api(_)) => {
            if !is_chat_specific_api_error(&err.request_error) {
                note_rich_api_failure_at(unix_now_secs());
            }
            metrics.record_tg_api("sendRichMessage", false, elapsed, false);
            tracing::warn!(
                error = %err.request_error,
                "sendRichMessage rejected by API, falling back to HTML"
            );
            Ok(RichSendOutcome::FallbackToHtml)
        }
        Err(err) => {
            let is_429 = matches!(err.request_error, RequestError::RetryAfter(_));
            metrics.record_tg_api("sendRichMessage", false, elapsed, is_429);
            Err(err.request_error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dnd_domain::model::{CampaignId, CharacterId, UserId as DomainUserId};
    use dnd_rules::pregens::PregenArchetype;

    fn sample_sheet() -> CharacterSheet {
        dnd_rules::pregens::build_pregen(
            PregenArchetype::Fighter,
            CharacterId("ch-1".into()),
            CampaignId("c-1".into()),
            DomainUserId(7),
        )
    }

    #[test]
    fn private_and_public_fallback_payloads_stay_distinct() {
        let sheet = sample_sheet();
        let private_payload = PrivateHtml::new("<b>Секрет: ключ под плитой</b>".into());
        let public_fallback = PublicFallbackHtml::from_public_character_sheet(&sheet, |s| {
            format!("Герой {}", s.name)
        });
        assert!(private_payload.as_str().contains("Секрет"));
        assert!(public_fallback.as_str().starts_with("Герой "));
        assert!(!public_fallback.as_str().contains("Секрет"));

        let notice = PublicFallbackHtml::static_notice("Откройте карточку в личке.");
        assert_eq!(notice.as_str(), "Откройте карточку в личке.");
        assert_eq!(format!("{private_payload:?}"), "PrivateHtml([REDACTED])");
    }

    #[test]
    fn rich_circuit_breaker_opens_after_three_failures_and_expires() {
        RICH_CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
        RICH_DISABLED_UNTIL_UNIX.store(0, Ordering::Relaxed);
        let t0 = 1_700_000_000;
        assert!(!rich_circuit_open_at(t0));
        note_rich_api_failure_at(t0);
        note_rich_api_failure_at(t0);
        assert!(!rich_circuit_open_at(t0));
        note_rich_success();
        note_rich_api_failure_at(t0);
        note_rich_api_failure_at(t0);
        assert!(!rich_circuit_open_at(t0));
        note_rich_api_failure_at(t0);
        assert!(rich_circuit_open_at(t0));
        assert!(rich_circuit_open_at(t0 + RICH_CIRCUIT_OPEN_SECS - 1));
        assert!(!rich_circuit_open_at(t0 + RICH_CIRCUIT_OPEN_SECS));
        RICH_CONSECUTIVE_ERRORS.store(0, Ordering::Relaxed);
        RICH_DISABLED_UNTIL_UNIX.store(0, Ordering::Relaxed);
    }

    #[test]
    fn ephemeral_panel_tracker_put_get_take_and_evicts_fifo() {
        let tracker = EphemeralPanelTracker::new();
        let det_a = EphemeralPanelKind::Details("rec-a".into());
        let det_b = EphemeralPanelKind::Details("rec-b".into());
        tracker.put(-100, 1, det_a.clone(), EphemeralMessageId(10));
        tracker.put(-100, 1, det_b.clone(), EphemeralMessageId(20));
        assert_eq!(tracker.get(-100, 1, &det_a), Some(EphemeralMessageId(10)));
        assert_eq!(tracker.get(-100, 1, &det_b), Some(EphemeralMessageId(20)));
        // Overwriting updates value in place without consuming a second slot.
        tracker.put(-100, 1, det_a.clone(), EphemeralMessageId(11));
        assert_eq!(tracker.get(-100, 1, &det_a), Some(EphemeralMessageId(11)));
        // compare-and-remove does not evict a newer ID.
        assert!(!tracker.take_if(-100, 1, &det_a, EphemeralMessageId(10)));
        assert_eq!(tracker.get(-100, 1, &det_a), Some(EphemeralMessageId(11)));
        assert!(tracker.take_if(-100, 1, &det_a, EphemeralMessageId(11)));
        assert_eq!(tracker.get(-100, 1, &det_a), None);
        assert_eq!(tracker.take(-100, 1, &det_b), Some(EphemeralMessageId(20)));

        for i in 0..=EPHEMERAL_PANEL_CACHE_CAP {
            let uid = u64::try_from(i).unwrap_or(0);
            let eid = i32::try_from(i).unwrap_or(0);
            tracker.put(
                -100,
                uid,
                EphemeralPanelKind::SceneMenu,
                EphemeralMessageId(eid),
            );
        }
        assert_eq!(tracker.get(-100, 0, &EphemeralPanelKind::SceneMenu), None);
        assert_eq!(
            tracker.get(
                -100,
                u64::try_from(EPHEMERAL_PANEL_CACHE_CAP).unwrap_or(0),
                &EphemeralPanelKind::SceneMenu
            ),
            Some(EphemeralMessageId(
                i32::try_from(EPHEMERAL_PANEL_CACHE_CAP).unwrap_or(0)
            ))
        );
    }
}
