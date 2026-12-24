//! Reviewed local covers for the compact opening post.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use teloxide::prelude::*;
use teloxide::types::{
    FileId, InlineKeyboardMarkup, InputFile, InputMedia, InputMediaPhoto, ParseMode,
};
use teloxide::{ApiError, RequestError};

use crate::bot::BotContext;
use crate::short_post::RenderedShortPost;
use crate::{TgBot, observe_tg};

const COVER_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CoverOutcome {
    Applied,
    Timeout,
    ApiError,
}

impl CoverOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Applied => "applied",
            Self::Timeout => "timeout",
            Self::ApiError => "api_error",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Cover {
    HarborTavern,
    FantasyRoad,
}

impl Cover {
    // Only the reviewed, observable introduction reaches the selector.
    fn for_opening(public_intro: &str) -> Self {
        let intro = public_intro.to_lowercase();
        let has_harbor_word = intro
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .any(|word| {
                matches!(word, "порт" | "порта" | "порту" | "портом" | "порте")
                    || word.starts_with("портов")
                    || word.starts_with("гаван")
            });
        let has_venue_word = intro
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .any(|word| word.starts_with("таверн") || word.starts_with("трактир"));
        if intro.contains("за окном ливень. у камина") || (has_harbor_word && has_venue_word)
        {
            Self::HarborTavern
        } else {
            Self::FantasyRoad
        }
    }

    fn upload(self) -> InputFile {
        let (name, bytes): (_, &'static [u8]) = match self {
            Self::HarborTavern => (
                "harbor-tavern-v1.jpg",
                include_bytes!("../assets/illustrations/harbor-tavern-v1.jpg"),
            ),
            Self::FantasyRoad => (
                "fantasy-road-v1.jpg",
                include_bytes!("../assets/illustrations/fantasy-road-v1.jpg"),
            ),
        };
        InputFile::memory(bytes).file_name(name)
    }
}

#[derive(Default)]
pub(crate) struct OpeningCovers {
    pub(crate) chats: HashSet<i64>,
    // Telegram scopes a file_id to one bot. The asset version is fixed for this process.
    files: Mutex<HashMap<(u64, Cover), FileId>>,
}

impl OpeningCovers {
    async fn apply<F, Fut>(&self, bot: u64, cover: Cover, mut edit: F) -> CoverOutcome
    where
        F: FnMut(InputFile) -> Fut,
        Fut: Future<Output = ResponseResult<Message>>,
    {
        let key = (bot, cover);
        let cached = self
            .files
            .lock()
            .ok()
            .and_then(|files| files.get(&key).cloned());
        let attempt = async {
            if let Some(id) = cached {
                match edit(InputFile::file_id(id.clone())).await {
                    Ok(sent) => return Ok(sent),
                    Err(RequestError::Api(err)) => {
                        if matches!(
                            &err,
                            ApiError::MessageNotModified
                                | ApiError::MessageToEditNotFound
                                | ApiError::MessageCantBeEdited
                                | ApiError::ChatNotFound
                                | ApiError::BotKicked
                        ) {
                            return Err(RequestError::Api(err));
                        }
                        if let Ok(mut files) = self.files.lock()
                            && files.get(&key) == Some(&id)
                        {
                            files.remove(&key);
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            edit(cover.upload()).await
        };
        match tokio::time::timeout(COVER_TIMEOUT, attempt).await {
            Err(_elapsed) => CoverOutcome::Timeout,
            Ok(Ok(sent)) => {
                if let Some(size) = sent.photo().and_then(|sizes| sizes.last())
                    && let Ok(mut files) = self.files.lock()
                {
                    files.insert(key, size.file.id.clone());
                }
                CoverOutcome::Applied
            }
            Ok(Err(_)) => CoverOutcome::ApiError,
        }
    }
}

pub(crate) async fn decorate_opening(
    ctx: &BotContext,
    bot: &TgBot,
    sent: &Message,
    post: &RenderedShortPost,
    keyboard: InlineKeyboardMarkup,
    public_intro: &str,
    window: &dnd_domain::window::ActionWindow,
) {
    if !ctx.opening_covers.chats.contains(&sent.chat.id.0) {
        return;
    }
    let Some(caption) = post.opening_caption() else {
        return;
    };
    let Some(bot_id) = ctx.bot_id() else {
        return;
    };
    let cover = Cover::for_opening(public_intro);
    match ctx
        .coordinator
        .storage
        .get_open_window(&window.campaign_id)
        .await
    {
        Err(_) => {
            tracing::warn!(
                outcome = "storage_error",
                "opening cover window lookup failed"
            );
            return;
        }
        Ok(active)
            if !active.as_ref().is_some_and(|a| {
                a.id == window.id && a.status == dnd_domain::window::WindowStatus::Open
            }) =>
        {
            return;
        }
        Ok(_) => {}
    }
    let outcome = ctx
        .opening_covers
        .apply(bot_id.0, cover, |file| {
            let photo = InputMediaPhoto::new(file)
                .caption(caption)
                .parse_mode(ParseMode::Html)
                .show_caption_above_media(true);
            observe_tg(
                &ctx.metrics,
                "editMessageMedia",
                bot.edit_message_media(sent.chat.id, sent.id, InputMedia::Photo(photo))
                    .reply_markup(keyboard.clone())
                    .send(),
            )
        })
        .await;
    if outcome != CoverOutcome::Applied {
        tracing::warn!(
            cover = ?cover,
            outcome = outcome.as_str(),
            "opening cover was not applied"
        );
    }
    if matches!(outcome, CoverOutcome::Applied | CoverOutcome::Timeout) {
        match ctx
            .coordinator
            .storage
            .get_open_window(&window.campaign_id)
            .await
        {
            Err(_) => {
                tracing::warn!(
                    outcome = "storage_error",
                    "opening cover window recheck failed"
                );
            }
            Ok(active)
                if !active.as_ref().is_some_and(|a| {
                    a.id == window.id && a.status == dnd_domain::window::WindowStatus::Open
                }) =>
            {
                crate::cleanup::clear_inline_buttons(bot, &ctx.metrics, sent.chat.id, sent.id)
                    .await;
            }
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::short_post::render_short_start;
    use serde_json::json;
    use std::{collections::VecDeque, future::ready};

    #[test]
    fn cover_and_caption_use_only_the_rendered_opening() {
        let intro = "За окном ливень. У камина спорят о пропавших учениках.";
        assert_eq!(Cover::for_opening(intro), Cover::HarborTavern);
        assert_eq!(
            Cover::for_opening("На перевале сильный ветер."),
            Cover::FantasyRoad
        );
        assert_eq!(
            Cover::for_opening("В таверне висит портрет."),
            Cover::FantasyRoad
        );
        assert_eq!(
            Cover::for_opening("В трактире открылся портал."),
            Cover::FantasyRoad
        );
        let mut post = render_short_start("Гавань & мост", intro, 1_000, false);
        assert!(post.opening_caption().is_some());
        assert!(post.main_html.contains("Ответьте на этот пост."));
        post.main_html = "<b>".to_owned() + &"🎲".repeat(513) + "</b>";
        assert!(post.opening_caption().is_none());
    }

    #[tokio::test]
    async fn cache_uses_current_bot_and_reuploads_a_rejected_id_once() {
        let catalog = OpeningCovers::default();
        let mut requests = Vec::new();
        let photo = |id: &str| {
            serde_json::from_value(json!({
                "message_id": 1, "date": 1, "chat": {"id": 9, "type": "private", "first_name": "A"},
                "photo": [{"file_id": id, "file_unique_id": "unique", "width": 10, "height": 10}]
            }))
            .unwrap()
        };
        let mut responses = VecDeque::from([
            Ok(photo("first")),
            Err(RequestError::Api(ApiError::FileIdInvalid)),
            Ok(photo("second")),
            Err(RequestError::Api(ApiError::MessageNotModified)),
            Ok(photo("other-bot")),
        ]);
        let mut edit = |file: InputFile| {
            requests.push(serde_json::to_value(file).unwrap());
            ready(responses.pop_front().unwrap())
        };
        for bot in [1, 1, 1, 2] {
            catalog.apply(bot, Cover::HarborTavern, &mut edit).await;
        }
        assert_eq!(requests.len(), 5);
        assert_eq!(requests[1], "first");
        assert_eq!(requests[3], "second");
        for index in [0, 2, 4] {
            assert!(requests[index].as_str().unwrap().starts_with("attach://"));
        }
    }

    #[tokio::test]
    async fn unknown_api_error_evicts_cache_and_reuploads_once() {
        let catalog = OpeningCovers::default();
        let mut requests = Vec::new();
        let photo = |id: &str| {
            serde_json::from_value(json!({
                "message_id": 1, "date": 1, "chat": {"id": 9, "type": "private", "first_name": "A"},
                "photo": [{"file_id": id, "file_unique_id": "unique", "width": 10, "height": 10}]
            }))
            .unwrap()
        };
        let mut responses = VecDeque::from([
            Ok(photo("cached")),
            Err(RequestError::Api(ApiError::Unknown(
                "wrong remote file identifier specified".into(),
            ))),
            Ok(photo("fresh")),
        ]);
        let mut edit = |file: InputFile| {
            requests.push(serde_json::to_value(file).unwrap());
            ready(responses.pop_front().unwrap())
        };
        catalog.apply(1, Cover::HarborTavern, &mut edit).await;
        catalog.apply(1, Cover::HarborTavern, &mut edit).await;
        assert_eq!(requests.len(), 3);
        assert!(requests[0].as_str().unwrap().starts_with("attach://"));
        assert_eq!(requests[1], "cached");
        assert!(requests[2].as_str().unwrap().starts_with("attach://"));
    }

    #[test]
    fn embedded_jpegs_use_jpeg_markers_and_stay_under_the_size_budget() {
        let harbor: &[u8] = include_bytes!("../assets/illustrations/harbor-tavern-v1.jpg");
        let fantasy: &[u8] = include_bytes!("../assets/illustrations/fantasy-road-v1.jpg");
        for bytes in [harbor, fantasy] {
            assert!(bytes.starts_with(&[0xFF, 0xD8]));
            assert!(bytes.ends_with(&[0xFF, 0xD9]));
            assert!(bytes.len() < 500_000);
            assert!(!bytes.windows(6).any(|w| w == b"Exif\0\0"));
            assert!(
                !bytes
                    .windows(b"http://ns.adobe.com/xap".len())
                    .any(|w| w == b"http://ns.adobe.com/xap")
            );
            assert!(!bytes.windows(4).any(|w| w == b"jumb"));
        }
    }
}
