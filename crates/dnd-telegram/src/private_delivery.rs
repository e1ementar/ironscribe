//! Typed separation between private/ephemeral HTML payloads and safe public group fallbacks.
//!
//! `PrivateHtml` intentionally does not implement `Deref<Target = str>` or `AsRef<str>`,
//! so private payloads cannot be accidentally passed to `send_text_html`. Group fallback
//! delivery requires an explicitly constructed [`PublicFallbackHtml`].

use std::time::Instant;

use dnd_domain::model::CharacterSheet;
use dnd_telemetry::Metrics;
use teloxide::RequestError;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardMarkup, MessageId, ParseMode, UserId};
use tg_raw::{BotApi10Ext as _, EphemeralMessageParameters, SendEphemeralMessageSetters as _};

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
            return None;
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
    send_text_html(
        bot,
        metrics,
        target,
        public_fallback.as_str(),
        Some(public_fallback_kb),
    )
    .await
    .ok()
    .map(|m| m.id)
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
}
