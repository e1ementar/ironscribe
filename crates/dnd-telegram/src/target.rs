//! Telegram chat + Forum Topic addressing (`ChatTarget`) and fallback senders.

use std::time::Duration;

use dnd_telemetry::Metrics;
use teloxide::prelude::*;
use teloxide::types::{
    ChatId, InlineKeyboardMarkup, InputFile, LinkPreviewOptions, Message, MessageId, ParseMode,
    ReplyParameters, ThreadId, UserId,
};

use crate::{TgBot, observe_tg};

/// Destination chat plus optional Forum Topic thread id.
/// `thread_id: None` targets General or a non-forum chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatTarget {
    pub chat_id: ChatId,
    pub thread_id: Option<ThreadId>,
}

impl ChatTarget {
    /// Extract destination from an incoming Telegram message.
    /// Only reads `thread_id` when `msg.is_topic_message` is true so ordinary
    /// group reply chains are never mistaken for forum topics.
    #[must_use]
    pub fn from_message(msg: &Message) -> Self {
        let thread_id = if msg.is_topic_message {
            msg.thread_id
        } else {
            None
        };
        Self {
            chat_id: msg.chat.id,
            thread_id,
        }
    }

    /// Build a destination from stored DB columns (`<= 1` maps to General `None`).
    #[must_use]
    pub fn from_db(chat_id: i64, thread_id: Option<i32>) -> Self {
        Self {
            chat_id: ChatId(chat_id),
            thread_id: thread_id
                .filter(|&id| id > 1)
                .map(|id| ThreadId(MessageId(id))),
        }
    }

    /// Extract raw `i32` thread id for DB storage (`None` for General).
    #[must_use]
    pub fn thread_id_i32(self) -> Option<i32> {
        self.thread_id.map(|t| t.0.0).filter(|&id| id > 1)
    }
}

/// True only when `msg` is a genuine reply to one of this bot's messages
/// (filtering out Telegram's implicit topic-root `forum_topic_created` replies
/// in forum supergroups without breaking normal supergroup reply chains).
#[must_use]
pub fn is_real_reply_to_bot(msg: &Message, bot_id: UserId) -> bool {
    let Some(reply) = msg.reply_to_message() else {
        return false;
    };
    let is_topic_root_reply = msg.is_topic_message && Some(reply.id) == msg.thread_id.map(|t| t.0);
    reply.from.as_ref().map(|u| u.id) == Some(bot_id)
        && reply.forum_topic_created().is_none()
        && !is_topic_root_reply
}

/// True ONLY for terminal chat-gone errors (kicked, blocked, deactivated, chat not found).
/// Temporary permission restrictions ("Forbidden: not enough rights...") return `false` so
/// muted bots never get permanently marked as left!
#[must_use]
pub(crate) fn is_chat_gone_str(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("bot was kicked")
        || lower.contains("bot was blocked")
        || lower.contains("chat not found")
        || lower.contains("group chat was deactivated")
        || lower.contains("user is deactivated")
        || lower.contains("bot is not a member")
        || lower.contains("kicked from the")
}

#[must_use]
pub(crate) fn is_chat_gone(err: &teloxide::RequestError) -> bool {
    is_chat_gone_str(&err.to_string())
}

#[must_use]
pub(crate) fn is_topic_closed_str(text: &str) -> bool {
    text.to_ascii_lowercase().contains("topic_closed")
}

#[must_use]
pub(crate) fn is_topic_deleted_str(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("message thread not found") || lower.contains("topic_deleted")
}

#[must_use]
pub(crate) fn is_topic_gone_str(text: &str) -> bool {
    is_topic_deleted_str(text) || is_topic_closed_str(text)
}

#[must_use]
pub(crate) fn is_topic_gone(err: &teloxide::RequestError) -> bool {
    is_topic_gone_str(&err.to_string())
}

#[must_use]
pub(crate) fn is_topic_closed(err: &teloxide::RequestError) -> bool {
    is_topic_closed_str(&err.to_string())
}

#[must_use]
pub(crate) fn is_topic_deleted(err: &teloxide::RequestError) -> bool {
    is_topic_deleted_str(&err.to_string())
}

#[must_use]
pub(crate) fn is_parse_entities_str(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("can't parse entities") || lower.contains("parse entities")
}

#[must_use]
pub(crate) fn is_parse_entities(err: &teloxide::RequestError) -> bool {
    is_parse_entities_str(&err.to_string())
}

/// Safely strip Telegram HTML tags for plain-text fallback without swallowing text after an
/// unclosed `<`, preserving `<a href="URL">label</a>` URLs, and decoding `&amp;` LAST.
pub(crate) fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut pending_href: Option<String> = None;

    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..lt]);
        let after_lt = &rest[lt + 1..];
        let starts_tag = after_lt
            .chars()
            .next()
            .is_some_and(|c| c == '/' || c.is_ascii_alphabetic());
        if starts_tag
            && let Some(gt) = after_lt.find('>')
            && gt <= 256
        {
            let tag_inner = &after_lt[..gt];
            let lower_tag = tag_inner.trim().to_ascii_lowercase();
            if lower_tag.starts_with("a ")
                && let Some(href_pos) = tag_inner.to_ascii_lowercase().find("href=\"")
            {
                let url_start = href_pos + 6;
                if let Some(url_end) = tag_inner[url_start..].find('"') {
                    pending_href = Some(tag_inner[url_start..url_start + url_end].to_owned());
                }
            } else if lower_tag == "/a"
                && let Some(url) = pending_href.take()
            {
                let clean_url = decode_html_entities(&url);
                if !clean_url.is_empty() && !out.ends_with(&clean_url) {
                    out.push_str(" (");
                    out.push_str(&clean_url);
                    out.push(')');
                }
            }
            rest = &after_lt[gt + 1..];
        } else {
            out.push('<');
            rest = after_lt;
        }
    }
    decode_html_entities(&out)
}

fn decode_html_entities(s: &str) -> String {
    // Decode &lt;/&gt;/&quot; FIRST and &amp; LAST so `&amp;lt;` becomes `&lt;`, never `<`.
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn is_transient_connect_error(err: &teloxide::RequestError) -> bool {
    matches!(err, teloxide::RequestError::Network(net) if net.is_connect())
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_text(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    text: &str,
    html: bool,
    keyboard: Option<InlineKeyboardMarkup>,
    reply_to: Option<MessageId>,
    use_thread: bool,
) -> ResponseResult<Message> {
    let mut attempt = 0u8;
    let mut use_html = html;
    let mut body = text.to_owned();
    loop {
        let mut req = bot
            .send_message(target.chat_id, body.clone())
            .link_preview_options(LinkPreviewOptions {
                is_disabled: true,
                url: None,
                prefer_small_media: false,
                prefer_large_media: false,
                show_above_text: false,
            });
        if use_html {
            req = req.parse_mode(ParseMode::Html);
        }
        if let Some(kb) = keyboard.clone() {
            req = req.reply_markup(kb);
        }
        if let Some(reply_id) = reply_to {
            req =
                req.reply_parameters(ReplyParameters::new(reply_id).allow_sending_without_reply());
        }
        if use_thread && let Some(thread_id) = target.thread_id {
            req = req.message_thread_id(thread_id);
        }
        match observe_tg(metrics, "sendMessage", req.send()).await {
            Ok(msg) => return Ok(msg),
            Err(err) if use_html && is_parse_entities(&err) => {
                tracing::warn!(
                    chat_id = target.chat_id.0,
                    error = %err,
                    "HTML entity parse rejected by Telegram; retrying once as plain text"
                );
                use_html = false;
                body = strip_html_tags(&body);
            }
            Err(teloxide::RequestError::RetryAfter(secs))
                if attempt == 0 && secs.seconds() <= 10 =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_secs(u64::from(secs.seconds()).max(1))).await;
            }
            Err(err) if attempt == 0 && is_transient_connect_error(&err) => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Send an HTML message to `target`, falling back to General if the topic is closed/deleted
/// and falling back to plain text if Telegram rejects HTML entities.
pub async fn send_text_html(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    text: &str,
    keyboard: Option<InlineKeyboardMarkup>,
) -> ResponseResult<Message> {
    send_text_html_reply(bot, metrics, target, text, keyboard, None).await
}

/// Send an HTML message optionally replying to `reply_to`, with topic & HTML fallback.
pub async fn send_text_html_reply(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    text: &str,
    keyboard: Option<InlineKeyboardMarkup>,
    reply_to: Option<MessageId>,
) -> ResponseResult<Message> {
    match dispatch_text(
        bot,
        metrics,
        target,
        text,
        true,
        keyboard.clone(),
        reply_to,
        true,
    )
    .await
    {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            dispatch_text(bot, metrics, target, text, true, keyboard, reply_to, false).await
        }
        Err(err) => Err(err),
    }
}

/// Send a plain-text message to `target`, falling back to General if the topic is closed/deleted.
pub async fn send_plain(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    text: &str,
) -> ResponseResult<Message> {
    match dispatch_text(bot, metrics, target, text, false, None, None, true).await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            dispatch_text(bot, metrics, target, text, false, None, None, false).await
        }
        Err(err) => Err(err),
    }
}

/// Send a photo with HTML caption to `target`, with General fallback.
pub async fn send_photo_html(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    bytes: Vec<u8>,
    filename: &'static str,
    caption: &str,
) -> ResponseResult<Message> {
    let mut req = bot
        .send_photo(
            target.chat_id,
            InputFile::memory(bytes.clone()).file_name(filename),
        )
        .caption(caption)
        .parse_mode(ParseMode::Html);
    if let Some(thread_id) = target.thread_id {
        req = req.message_thread_id(thread_id);
    }
    match observe_tg(metrics, "sendPhoto", req.send()).await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            observe_tg(
                metrics,
                "sendPhoto",
                bot.send_photo(target.chat_id, InputFile::memory(bytes).file_name(filename))
                    .caption(caption)
                    .parse_mode(ParseMode::Html)
                    .send(),
            )
            .await
        }
        Err(err) => Err(err),
    }
}

/// Send a document with caption to `target`, with General fallback.
pub async fn send_document_plain(
    bot: &TgBot,
    metrics: &Metrics,
    target: ChatTarget,
    bytes: Vec<u8>,
    filename: &'static str,
    caption: &str,
) -> ResponseResult<Message> {
    let mut req = bot
        .send_document(
            target.chat_id,
            InputFile::memory(bytes.clone()).file_name(filename),
        )
        .caption(caption);
    if let Some(thread_id) = target.thread_id {
        req = req.message_thread_id(thread_id);
    }
    match observe_tg(metrics, "sendDocument", req.send()).await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            observe_tg(
                metrics,
                "sendDocument",
                bot.send_document(target.chat_id, InputFile::memory(bytes).file_name(filename))
                    .caption(caption)
                    .send(),
            )
            .await
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_db_maps_none_and_general_to_none_and_topic_to_thread() {
        assert_eq!(ChatTarget::from_db(-100, None).thread_id, None);
        assert_eq!(ChatTarget::from_db(-100, Some(0)).thread_id, None);
        assert_eq!(ChatTarget::from_db(-100, Some(1)).thread_id, None);
        assert_eq!(
            ChatTarget::from_db(-100, Some(42)).thread_id,
            Some(ThreadId(MessageId(42)))
        );
        assert_eq!(
            ChatTarget::from_db(-100, Some(42)).thread_id_i32(),
            Some(42)
        );
        assert_eq!(ChatTarget::from_db(-100, Some(1)).thread_id_i32(), None);
    }

    #[test]
    fn classifies_chat_gone_and_topic_gone_errors() {
        assert!(is_chat_gone_str(
            "Forbidden: bot was kicked from the supergroup chat"
        ));
        assert!(is_chat_gone_str("Bad Request: chat not found"));
        assert!(is_chat_gone_str("Forbidden: bot was blocked by the user"));
        assert!(is_chat_gone_str("Forbidden: group chat was deactivated"));
        assert!(!is_chat_gone_str("Too Many Requests: retry after 5"));
        // Temporary restriction/mute MUST NOT trigger permanent mark_chat_left!
        assert!(!is_chat_gone_str(
            "Forbidden: not enough rights to send text messages to the chat"
        ));

        assert!(is_topic_gone_str("Bad Request: message thread not found"));
        assert!(is_topic_deleted_str("Bad Request: TOPIC_DELETED"));
        assert!(is_topic_closed_str("Bad Request: TOPIC_CLOSED"));
        assert!(!is_topic_deleted_str("Bad Request: TOPIC_CLOSED"));
        // Temporary chat mute must NOT be treated as topic deletion (must not freeze campaign).
        assert!(!is_topic_gone_str(
            "Bad Request: not enough rights to send text messages to the chat"
        ));
        assert!(!is_topic_gone_str("Bad Gateway"));
        assert!(is_parse_entities_str(
            "Bad Request: can't parse entities: Can't find end tag"
        ));
        assert_eq!(strip_html_tags("<b>Привет &amp; пока</b>"), "Привет & пока");
        assert_eq!(strip_html_tags("HP < 5 и <b>живой</b>"), "HP < 5 и живой");
        assert_eq!(strip_html_tags("&amp;lt;tag&amp;gt;"), "&lt;tag&gt;");
        assert_eq!(
            strip_html_tags("Помочь: <a href=\"https://example.com\">сайт</a>"),
            "Помочь: сайт (https://example.com)"
        );
    }
}
