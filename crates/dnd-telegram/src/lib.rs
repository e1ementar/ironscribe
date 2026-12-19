//! Telegram adapter: teloxide handlers, callback token registry,
//! HTML escaping/chunking, deadline sweeper, and Bot API 10.5 styling via `tg-raw`.

pub mod bot;
pub mod cleanup;
pub mod releases;
pub mod target;

use std::sync::Arc;

use dnd_telemetry::Metrics;
use serde_json::Value;
use teloxide::{Bot, RequestError};
use tg_raw::{ButtonAppearance, ButtonPolicy, ButtonStyle, RawObserver, StyledBot, TgRaw};

/// Primary Telegram bot type wrapped in `tg-raw::StyledBot` for Bot API 10.5
/// styled and disabled inline buttons.
pub type TgBot = StyledBot;

/// Callback data prefixes used by [`IronscribeButtonPolicy`] to assign Bot API 10.5 styles.
pub const CB_PREFIX_ROLL: &str = "r:";
pub const CB_PREFIX_SAFE: &str = "sf:";
pub const CB_PREFIX_JOIN: &str = "jc:";
pub const CB_PREFIX_VOTE: &str = "v:";
pub const CB_PREFIX_RESTART_OK: &str = "ro:";
pub const CB_PREFIX_RESTART_CANCEL: &str = "rc:";
pub const CB_NOOP_DISABLED: &str = "noop";

/// Maps Ironscribe inline button `callback_data` prefixes to Bot API 10.5 styles/disabled state.
#[derive(Debug, Default)]
pub struct IronscribeButtonPolicy;

impl ButtonPolicy for IronscribeButtonPolicy {
    fn button_appearance(&self, button: &Value, _is_group: bool) -> ButtonAppearance {
        let Some(data) = button.get("callback_data").and_then(Value::as_str) else {
            return ButtonAppearance::default();
        };
        if data == CB_NOOP_DISABLED {
            return ButtonAppearance {
                style: None,
                icon_custom_emoji_id: None,
                disabled: true,
            };
        }
        let style = if data.starts_with(CB_PREFIX_ROLL) || data.starts_with(CB_PREFIX_VOTE) {
            Some(ButtonStyle::Primary)
        } else if data.starts_with(CB_PREFIX_SAFE) || data.starts_with(CB_PREFIX_JOIN) {
            Some(ButtonStyle::Success)
        } else if data.starts_with(CB_PREFIX_RESTART_OK) {
            Some(ButtonStyle::Danger)
        } else {
            None
        };
        ButtonAppearance {
            style,
            icon_custom_emoji_id: None,
            disabled: false,
        }
    }
}

struct MetricsRawObserver {
    metrics: Arc<Metrics>,
}

impl RawObserver for MetricsRawObserver {
    fn on_error(&self, method: &str, err: &RequestError) {
        let is_429 = matches!(err, RequestError::RetryAfter(_));
        let static_method = match method {
            "sendMessage" => "sendMessage",
            "editMessageText" => "editMessageText",
            "editMessageReplyMarkup" => "editMessageReplyMarkup",
            "deleteMessage" => "deleteMessage",
            "deleteMessages" => "deleteMessages",
            "setMessageReaction" => "setMessageReaction",
            _ => "raw_other",
        };
        self.metrics
            .record_tg_api(static_method, false, 0.0, is_429);
    }
}

/// Build the styled `TgBot` sharing one `reqwest::Client` between `teloxide::Bot` and `TgRaw`.
#[must_use]
pub fn build_styled_bot(
    bot_token: String,
    http_client: reqwest::Client,
    metrics: Arc<Metrics>,
) -> TgBot {
    let raw = TgRaw::new(
        http_client.clone(),
        "https://api.telegram.org",
        bot_token.clone(),
        Arc::new(MetricsRawObserver { metrics }),
    );
    let inner = Bot::with_client(bot_token, http_client);
    StyledBot::new(inner, raw, Arc::new(IronscribeButtonPolicy))
}
