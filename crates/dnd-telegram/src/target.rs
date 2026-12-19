//! Telegram chat + Forum Topic addressing (`ChatTarget`) and fallback senders.

use std::time::Duration;

use teloxide::prelude::*;
use teloxide::types::{
    ChatId, InlineKeyboardMarkup, InputFile, LinkPreviewOptions, Message, MessageId, ParseMode,
    ThreadId, UserId,
};

use crate::TgBot;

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

#[must_use]
pub(crate) fn is_chat_gone_str(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("forbidden")
        || lower.contains("chat not found")
        || lower.contains("kicked")
        || lower.contains("bot was blocked")
        || lower.contains("group chat was deactivated")
}

#[must_use]
pub(crate) fn is_chat_gone(err: &teloxide::RequestError) -> bool {
    is_chat_gone_str(&err.to_string())
}

#[must_use]
pub(crate) fn is_topic_gone_str(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("message thread not found")
        || lower.contains("topic_closed")
        || lower.contains("topic_deleted")
        || lower.contains("not enough rights to send")
}

#[must_use]
pub(crate) fn is_topic_gone(err: &teloxide::RequestError) -> bool {
    is_topic_gone_str(&err.to_string())
}

fn is_transient_connect_error(err: &teloxide::RequestError) -> bool {
    matches!(err, teloxide::RequestError::Network(net) if net.is_connect())
}

async fn dispatch_text(
    bot: &TgBot,
    target: ChatTarget,
    text: &str,
    html: bool,
    keyboard: Option<InlineKeyboardMarkup>,
    use_thread: bool,
) -> ResponseResult<Message> {
    let mut attempt = 0u8;
    loop {
        let mut req =
            bot.send_message(target.chat_id, text)
                .link_preview_options(LinkPreviewOptions {
                    is_disabled: true,
                    url: None,
                    prefer_small_media: false,
                    prefer_large_media: false,
                    show_above_text: false,
                });
        if html {
            req = req.parse_mode(ParseMode::Html);
        }
        if let Some(kb) = keyboard.clone() {
            req = req.reply_markup(kb);
        }
        if use_thread && let Some(thread_id) = target.thread_id {
            req = req.message_thread_id(thread_id);
        }
        match req.await {
            Ok(msg) => return Ok(msg),
            Err(err) if attempt == 0 && is_transient_connect_error(&err) => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

/// Send an HTML message to `target`, falling back to General if the topic is closed/deleted.
pub async fn send_text_html(
    bot: &TgBot,
    target: ChatTarget,
    text: &str,
    keyboard: Option<InlineKeyboardMarkup>,
) -> ResponseResult<Message> {
    match dispatch_text(bot, target, text, true, keyboard.clone(), true).await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            dispatch_text(bot, target, text, true, keyboard, false).await
        }
        Err(err) => Err(err),
    }
}

/// Send a plain-text message to `target`, falling back to General if the topic is closed/deleted.
pub async fn send_plain(bot: &TgBot, target: ChatTarget, text: &str) -> ResponseResult<Message> {
    match dispatch_text(bot, target, text, false, None, true).await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            dispatch_text(bot, target, text, false, None, false).await
        }
        Err(err) => Err(err),
    }
}

/// Send a photo with HTML caption to `target`, with General fallback.
pub async fn send_photo_html(
    bot: &TgBot,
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
    match req.await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            bot.send_photo(target.chat_id, InputFile::memory(bytes).file_name(filename))
                .caption(caption)
                .parse_mode(ParseMode::Html)
                .await
        }
        Err(err) => Err(err),
    }
}

/// Send a document with caption to `target`, with General fallback.
pub async fn send_document_plain(
    bot: &TgBot,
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
    match req.await {
        Ok(sent) => Ok(sent),
        Err(err) if target.thread_id.is_some() && is_topic_gone(&err) => {
            bot.send_document(target.chat_id, InputFile::memory(bytes).file_name(filename))
                .caption(caption)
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

        assert!(is_topic_gone_str("Bad Request: message thread not found"));
        assert!(is_topic_gone_str("Bad Request: TOPIC_CLOSED"));
        assert!(is_topic_gone_str("Bad Request: TOPIC_DELETED"));
        assert!(is_topic_gone_str(
            "Bad Request: not enough rights to send text messages to the chat"
        ));
        assert!(!is_topic_gone_str("Bad Gateway"));
    }
}
