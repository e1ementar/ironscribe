use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dnd_telemetry::Metrics;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tracing::debug;

use crate::{CB_NOOP_DISABLED, TgBot, observe_tg};

/// Minimum allowed non-zero auto-cleanup TTL (seconds).
pub const MIN_CLEANUP_SECS: u64 = 10;
/// Maximum allowed auto-cleanup TTL (seconds).
pub const MAX_CLEANUP_SECS: u64 = 3600;
/// Default auto-cleanup TTL for service messages (5 minutes).
pub const DEFAULT_CLEANUP_SECS: u64 = 300;
/// Short TTL for transient input/validation errors (60 seconds).
pub const EPHEMERAL_ERROR_SECS: u64 = 60;

/// Tracks scheduled auto-deletions of bot service messages so they can be
/// cancelled if a player interacts with the message before the timer fires.
#[derive(Default)]
pub struct CleanupTracker {
    pending: Mutex<HashMap<(i64, i32), (u64, AbortHandle)>>,
    next_gen: AtomicU64,
}

impl CleanupTracker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedule deletion of `(chat_id, msg_id)` after `delay`.
    /// Passing a zero delay is a no-op.
    pub async fn schedule_delete(
        self: &Arc<Self>,
        bot: TgBot,
        metrics: Arc<Metrics>,
        chat_id: ChatId,
        msg_id: MessageId,
        delay: Duration,
    ) {
        if delay.is_zero() {
            return;
        }
        let key = (chat_id.0, msg_id.0);
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed);
        let tracker = Arc::clone(self);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            {
                let mut guard = tracker.pending.lock().await;
                if guard.get(&key).is_some_and(|(g, _)| *g == generation) {
                    guard.remove(&key);
                }
            }
            match observe_tg(
                &metrics,
                "deleteMessage",
                bot.delete_message(chat_id, msg_id).send(),
            )
            .await
            {
                Ok(_) => {
                    metrics.record_cleanup_deleted();
                    debug!(
                        chat_id = dnd_telemetry::redact_chat_id_for_log(chat_id.0),
                        msg_id = msg_id.0,
                        "auto-deleted service message"
                    );
                }
                Err(err) => {
                    debug!(
                        chat_id = dnd_telemetry::redact_chat_id_for_log(chat_id.0),
                        msg_id = msg_id.0,
                        error = %err,
                        "skipping auto-delete (already deleted or missing permission)"
                    );
                }
            }
        });
        let mut guard = self.pending.lock().await;
        if let Some((_, prev)) = guard.insert(key, (generation, handle.abort_handle())) {
            prev.abort();
        }
    }

    /// Cancel a pending auto-delete when a user interacts with the message.
    pub async fn cancel(&self, chat_id: ChatId, msg_id: MessageId, metrics: &Metrics) -> bool {
        let key = (chat_id.0, msg_id.0);
        let handle = self.pending.lock().await.remove(&key);
        if let Some((_, h)) = handle {
            h.abort();
            metrics.record_cleanup_cancelled();
            true
        } else {
            false
        }
    }

    /// Cancel all pending auto-deletions for `chat_id` (e.g. after group -> supergroup migration
    /// where message IDs reset from 1).
    pub async fn cancel_chat(&self, chat_id: i64) {
        let mut guard = self.pending.lock().await;
        let keys: Vec<(i64, i32)> = guard
            .keys()
            .copied()
            .filter(|(cid, _)| *cid == chat_id)
            .collect();
        for key in keys {
            if let Some((_, h)) = guard.remove(&key) {
                h.abort();
            }
        }
    }
}

/// Batch-delete up to 100 messages per Bot API `deleteMessages` call.
pub async fn delete_messages_batch(
    bot: &TgBot,
    chat_id: ChatId,
    msg_ids: &[MessageId],
    metrics: &Metrics,
) {
    for chunk in msg_ids.chunks(100) {
        if chunk.is_empty() {
            continue;
        }
        if observe_tg(
            metrics,
            "deleteMessages",
            bot.delete_messages(chat_id, chunk.iter().copied()).send(),
        )
        .await
        .is_ok()
        {
            for _ in chunk {
                metrics.record_cleanup_deleted();
            }
        }
    }
}

/// Remove inline buttons from a closed scoreboard message so old history does
/// not accumulate dead buttons. Errors are logged and ignored.
pub async fn clear_inline_buttons(
    bot: &TgBot,
    metrics: &Metrics,
    chat_id: ChatId,
    msg_id: MessageId,
) {
    if let Err(err) = observe_tg(
        metrics,
        "editMessageReplyMarkup",
        bot.edit_message_reply_markup(chat_id, msg_id)
            .reply_markup(InlineKeyboardMarkup::default())
            .send(),
    )
    .await
    {
        debug!(
            chat_id = chat_id.0,
            msg_id = msg_id.0,
            error = %err,
            "could not clear inline buttons on closed scoreboard"
        );
    }
}

/// Replace inline buttons with a single Bot API 10.5 disabled result button (`disabled: true`).
pub async fn set_disabled_result_button(
    bot: &TgBot,
    metrics: &Metrics,
    chat_id: ChatId,
    msg_id: MessageId,
    label: &str,
) {
    let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
        label.to_owned(),
        CB_NOOP_DISABLED,
    )]]);
    if let Err(err) = observe_tg(
        metrics,
        "editMessageReplyMarkup",
        bot.edit_message_reply_markup(chat_id, msg_id)
            .reply_markup(kb)
            .send(),
    )
    .await
    {
        let lower = err.to_string().to_ascii_lowercase();
        if lower.contains("message is not modified")
            || lower.contains("message to edit not found")
            || lower.contains("message can't be edited")
        {
            debug!(
                chat_id = chat_id.0,
                msg_id = msg_id.0,
                error = %err,
                "disabled result button edit already applied or terminal"
            );
            return;
        }
        debug!(
            chat_id = chat_id.0,
            msg_id = msg_id.0,
            error = %err,
            "could not set disabled result button; falling back to clearing markup"
        );
        clear_inline_buttons(bot, metrics, chat_id, msg_id).await;
    }
}

/// Parse `/cleanup` argument: `"off"`/`"выкл"`/`"0"` -> `Some(0)`, integer in `10..=3600`,
/// or duration with suffix (`5м`, `5 мин`, `30с`, `30 сек`).
#[must_use]
pub fn parse_cleanup_arg(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().to_lowercase();
    if matches!(trimmed.as_str(), "off" | "выкл" | "нет" | "0") {
        return Some(0);
    }
    let (num_str, multiplier) = if let Some(v) = trimmed
        .strip_suffix("мин")
        .or_else(|| trimmed.strip_suffix("min"))
        .or_else(|| trimmed.strip_suffix('м'))
        .or_else(|| trimmed.strip_suffix('m'))
    {
        (v.trim(), 60_u64)
    } else if let Some(v) = trimmed
        .strip_suffix("сек")
        .or_else(|| trimmed.strip_suffix("sec"))
        .or_else(|| trimmed.strip_suffix('с'))
        .or_else(|| trimmed.strip_suffix('s'))
    {
        (v.trim(), 1_u64)
    } else {
        (trimmed.as_str(), 1_u64)
    };
    let val: u64 = num_str.parse().ok()?;
    let secs = val.checked_mul(multiplier)?;
    if (MIN_CLEANUP_SECS..=MAX_CLEANUP_SECS).contains(&secs) {
        Some(secs)
    } else {
        None
    }
}

/// Format seconds into human-friendly Russian duration (e.g. `5 мин`, `60 с`).
#[must_use]
pub fn format_cleanup_duration(secs: u64) -> String {
    if secs == 0 {
        "выключена".to_owned()
    } else if secs.is_multiple_of(60) {
        format!("{} мин", secs / 60)
    } else {
        format!("{secs} с")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_cleanup_args() {
        assert_eq!(parse_cleanup_arg("off"), Some(0));
        assert_eq!(parse_cleanup_arg("0"), Some(0));
        assert_eq!(parse_cleanup_arg("выкл"), Some(0));
        assert_eq!(parse_cleanup_arg("Выкл"), Some(0));
        assert_eq!(parse_cleanup_arg("ВЫКЛ"), Some(0));
        assert_eq!(parse_cleanup_arg("5м"), Some(300));
        assert_eq!(parse_cleanup_arg("5 мин"), Some(300));
        assert_eq!(parse_cleanup_arg("45с"), Some(45));
        assert_eq!(parse_cleanup_arg("300"), Some(300));
        assert_eq!(parse_cleanup_arg("10"), Some(10));
        assert_eq!(parse_cleanup_arg("3600"), Some(3600));
        assert_eq!(parse_cleanup_arg("5"), None);
        assert_eq!(parse_cleanup_arg("9999"), None);
        assert_eq!(parse_cleanup_arg("abc"), None);
    }

    #[test]
    fn formats_cleanup_durations_cleanly() {
        assert_eq!(format_cleanup_duration(0), "выключена");
        assert_eq!(format_cleanup_duration(300), "5 мин");
        assert_eq!(format_cleanup_duration(45), "45 с");
    }
}
