use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use dnd_telemetry::Metrics;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId};
use tokio::sync::Mutex;
use tokio::task::AbortHandle;
use tracing::debug;

use crate::{CB_NOOP_DISABLED, TgBot};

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
    pending: Mutex<HashMap<(i64, i32), AbortHandle>>,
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
        let tracker = Arc::clone(self);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            tracker.pending.lock().await.remove(&key);
            match bot.delete_message(chat_id, msg_id).await {
                Ok(_) => {
                    metrics.record_cleanup_deleted();
                    debug!(
                        chat_id = chat_id.0,
                        msg_id = msg_id.0,
                        "auto-deleted service message"
                    );
                }
                Err(err) => {
                    debug!(
                        chat_id = chat_id.0,
                        msg_id = msg_id.0,
                        error = %err,
                        "skipping auto-delete (already deleted or missing permission)"
                    );
                }
            }
        });
        let mut guard = self.pending.lock().await;
        if let Some(prev) = guard.insert(key, handle.abort_handle()) {
            prev.abort();
        }
    }

    /// Cancel a pending auto-delete when a user interacts with the message.
    pub async fn cancel(&self, chat_id: ChatId, msg_id: MessageId, metrics: &Metrics) -> bool {
        let key = (chat_id.0, msg_id.0);
        let handle = self.pending.lock().await.remove(&key);
        if let Some(h) = handle {
            h.abort();
            metrics.record_cleanup_cancelled();
            true
        } else {
            false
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
        if bot
            .delete_messages(chat_id, chunk.iter().copied())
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
pub async fn clear_inline_buttons(bot: &TgBot, chat_id: ChatId, msg_id: MessageId) {
    if let Err(err) = bot
        .edit_message_reply_markup(chat_id, msg_id)
        .reply_markup(InlineKeyboardMarkup::default())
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
    chat_id: ChatId,
    msg_id: MessageId,
    label: &str,
) {
    let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
        label.to_owned(),
        CB_NOOP_DISABLED,
    )]]);
    if let Err(err) = bot
        .edit_message_reply_markup(chat_id, msg_id)
        .reply_markup(kb)
        .await
    {
        debug!(
            chat_id = chat_id.0,
            msg_id = msg_id.0,
            error = %err,
            "could not set disabled result button; falling back to clearing markup"
        );
        clear_inline_buttons(bot, chat_id, msg_id).await;
    }
}

/// Parse `/cleanup` argument: `"off"` / `"0"` -> `Some(0)`, or integer in `10..=3600`.
#[must_use]
pub fn parse_cleanup_arg(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "off" | "выкл" | "нет" | "0") {
        return Some(0);
    }
    let secs: u64 = trimmed.parse().ok()?;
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
