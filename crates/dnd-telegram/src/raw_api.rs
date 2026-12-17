use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RawApiError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("telegram api returned non-ok status {status}: {body}")]
    ApiStatus { status: u16, body: String },
}

/// Thin raw Bot API client for newest Telegram methods (such as sendMessageDraft)
/// before high-level wrappers catch up.
#[derive(Clone)]
pub struct RawTelegramClient {
    http: reqwest::Client,
    token: SecretString,
    api_base: String,
}

#[derive(Debug, Serialize)]
struct SendMessageDraftPayload<'a> {
    chat_id: i64,
    draft_id: i64,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    parse_mode: Option<&'a str>,
}

impl RawTelegramClient {
    #[must_use]
    pub fn new(token: SecretString) -> Self {
        Self {
            http: reqwest::Client::new(),
            token,
            api_base: "https://api.telegram.org".to_string(),
        }
    }

    pub async fn send_message_draft(
        &self,
        chat_id: i64,
        draft_id: i64,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<(), RawApiError> {
        let url = format!(
            "{}/bot{}/sendMessageDraft",
            self.api_base,
            self.token.expose_secret()
        );
        let payload = SendMessageDraftPayload {
            chat_id,
            draft_id,
            text,
            parse_mode,
        };
        let resp = self.http.post(url).json(&payload).send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(RawApiError::ApiStatus {
                status: status.as_u16(),
                body,
            });
        }
        Ok(())
    }
}
