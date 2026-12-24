//! Reviewed local covers for the compact opening post.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use dnd_domain::window::WindowStatus;
use dnd_engine::WindowResolution;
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
    StoneArch,
}

impl Cover {
    // Only the reviewed, observable introduction reaches the selector.
    fn for_opening(public_intro: &str) -> Self {
        let intro = public_intro.to_lowercase();
        if intro.contains("за окном ливень. у камина")
            || ((intro.contains("порт") || intro.contains("гаван"))
                && (intro.contains("таверн") || intro.contains("трактир")))
        {
            Self::HarborTavern
        } else {
            Self::FantasyRoad
        }
    }

    fn for_scene_intro(public_intro: &str) -> Option<Self> {
        fn is_arch(t: &str) -> bool {
            t.starts_with("арк") || t.starts_with("ароч")
        }
        fn is_fork(t: &str) -> bool {
            t.starts_with("развилк")
        }
        fn is_dark(t: &str) -> bool {
            t.starts_with("темн")
        }
        fn is_passage(t: &str) -> bool {
            matches!(t, "ход" | "хода" | "ходу" | "ходом" | "ходе") || t.starts_with("проход")
        }
        fn is_bridge(t: &str) -> bool {
            matches!(t, "мост" | "моста" | "мосту" | "мостом" | "мосте") || t.starts_with("мостик")
        }
        let intro: String = public_intro
            .to_lowercase()
            .replace('\u{0451}', "е")
            .chars()
            .filter(|c| *c != '\u{0308}')
            .collect();
        let tokens: Vec<&str> = intro
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        if !tokens.iter().any(|t| is_arch(t))
            || !tokens.iter().any(|t| is_fork(t))
            || !tokens.iter().any(|t| is_dark(t))
            || !tokens.iter().any(|t| is_passage(t))
            || !tokens.iter().any(|t| is_bridge(t))
        {
            return None;
        }
        let negated = intro
            .split(['.', ',', ';', ':', '!', '?', '\u{2014}'])
            .any(|clause| {
                let words: Vec<&str> = clause
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|word| !word.is_empty())
                    .collect();
                words.iter().any(|w| matches!(*w, "нет" | "без" | "не"))
                    && words
                        .iter()
                        .any(|w| is_arch(w) || is_passage(w) || is_bridge(w))
            });
        if negated {
            return None;
        }
        if let (Some(left), Some(right)) = (
            tokens.iter().position(|&t| t == "слева"),
            tokens.iter().position(|&t| t == "справа"),
        ) {
            let bridge_closer_to_left = tokens.iter().enumerate().any(|(i, t)| {
                is_bridge(t) && left < i && (i < right || i - left < right.abs_diff(i))
            });
            let passage_after_right = tokens
                .iter()
                .enumerate()
                .any(|(i, t)| i > right && is_passage(t));
            if bridge_closer_to_left && passage_after_right {
                return None;
            }
        }
        Some(Self::StoneArch)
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
            Self::StoneArch => (
                "stone-arch-fork-v1.jpg",
                include_bytes!("../assets/illustrations/stone-arch-fork-v1.jpg"),
            ),
        };
        InputFile::memory(bytes).file_name(name)
    }
}

#[derive(Default)]
pub(crate) struct IllustrationCatalog {
    pub(crate) chats: HashSet<i64>,
    // Telegram scopes a file_id to one bot. The asset version is fixed for this process.
    files: Mutex<HashMap<(u64, Cover), FileId>>,
}

impl IllustrationCatalog {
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
) {
    if let Some(caption) = post.opening_caption() {
        decorate(
            ctx,
            bot,
            sent,
            caption,
            keyboard,
            Cover::for_opening(public_intro),
        )
        .await;
    }
}

pub(crate) async fn decorate_scene_entry(
    ctx: &BotContext,
    bot: &TgBot,
    sent: &Message,
    post: &RenderedShortPost,
    keyboard: InlineKeyboardMarkup,
    resolution: &WindowResolution,
) {
    if !ctx.illustrations.chats.contains(&sent.chat.id.0) || resolution.is_campaign_finished {
        return;
    }
    let Some(caption) = post.scene_caption() else {
        return;
    };
    let Some(cover) = resolution
        .next_scene_intro
        .as_deref()
        .and_then(Cover::for_scene_intro)
    else {
        return;
    };
    let Some(next) = &resolution.next_window else {
        return;
    };
    let active = match ctx
        .coordinator
        .storage
        .get_open_window(&next.campaign_id)
        .await
    {
        Ok(active) => active,
        Err(err) => {
            tracing::warn!(
                outcome = "storage_error",
                error = %err,
                "scene cover window lookup failed"
            );
            return;
        }
    };
    if !active
        .as_ref()
        .is_some_and(|a| a.id == next.id && a.status == WindowStatus::Open)
    {
        return;
    }
    decorate(ctx, bot, sent, caption, keyboard, cover).await;
    let active = match ctx
        .coordinator
        .storage
        .get_open_window(&next.campaign_id)
        .await
    {
        Ok(active) => active,
        Err(err) => {
            tracing::warn!(
                outcome = "storage_error",
                error = %err,
                "scene cover window recheck failed"
            );
            return;
        }
    };
    let still_open = active
        .as_ref()
        .is_some_and(|a| a.id == next.id && a.status == WindowStatus::Open);
    if still_open {
        return;
    }
    let cleared = observe_tg(
        &ctx.metrics,
        "editMessageReplyMarkup",
        bot.edit_message_reply_markup(sent.chat.id, sent.id).send(),
    )
    .await;
    if let Err(err) = cleared {
        tracing::warn!(error = %err, "failed to clear scene cover buttons");
    }
}

async fn decorate(
    ctx: &BotContext,
    bot: &TgBot,
    sent: &Message,
    caption: &str,
    keyboard: InlineKeyboardMarkup,
    cover: Cover,
) {
    if !ctx.illustrations.chats.contains(&sent.chat.id.0) {
        return;
    }
    let Some(bot_id) = ctx.bot_id() else {
        return;
    };
    let outcome = ctx
        .illustrations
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
            "illustration cover was not applied"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::short_post::render_short_start;
    use serde_json::json;
    use std::{collections::VecDeque, future::ready};

    #[test]
    fn a_fork_illustration_matches_only_public_features() {
        let scenario = dnd_domain::scenario::starter_oneshot_ashen_dawn();
        let scene = &scenario.scenes[&dnd_domain::scenario::SceneId("west-arch".into())];
        assert_eq!(
            Cover::for_scene_intro(&scene.player_intro),
            Some(Cover::StoneArch)
        );
        assert_eq!(
            Cover::for_scene_intro("Под каменной аркой развилка. Внизу темный ход, справа мост."),
            Some(Cover::StoneArch),
        );
        assert_eq!(
            Cover::for_scene_intro(
                "Под каменной аркой развилка. Внизу те\u{0308}мный ход, справа мост."
            ),
            Some(Cover::StoneArch),
        );
        assert_eq!(
            Cover::for_scene_intro("За ярмаркой развилка. Стемнело, вы выходите на мостовую."),
            None
        );
        assert_eq!(
            Cover::for_scene_intro("У развилки под аркой темный ход, но моста больше нет."),
            None
        );
        assert_eq!(
            Cover::for_scene_intro(
                "Развилка: слева каменный мост через поток, справа под аркой темный проход."
            ),
            None
        );
        assert_eq!(Cover::for_scene_intro("Герои увидели мост в долине."), None);
        assert_eq!(Cover::for_scene_intro(""), None);
    }

    #[test]
    fn cover_and_caption_use_only_the_rendered_opening() {
        let intro = "За окном ливень. У камина спорят о пропавших учениках.";
        assert_eq!(Cover::for_opening(intro), Cover::HarborTavern);
        assert_eq!(
            Cover::for_opening("На перевале сильный ветер."),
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
        let catalog = IllustrationCatalog::default();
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
        let catalog = IllustrationCatalog::default();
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
        let stone: &[u8] = include_bytes!("../assets/illustrations/stone-arch-fork-v1.jpg");
        for bytes in [harbor, fantasy, stone] {
            assert!(bytes.starts_with(&[0xFF, 0xD8]));
            assert!(bytes.ends_with(&[0xFF, 0xD9]));
            assert!(bytes.len() < 500_000);
            assert!(!bytes.windows(6).any(|w| w == b"Exif\0\0"));
        }
    }
}
