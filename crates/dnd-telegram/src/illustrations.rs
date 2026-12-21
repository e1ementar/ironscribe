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
        let intro = public_intro.to_lowercase().replace('ё', "е");
        ["арк", "развилк", "темн", "ход", "мост"]
            .iter()
            .all(|word| intro.contains(word))
            .then_some(Self::StoneArch)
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
    async fn apply<F, Fut>(&self, bot: u64, cover: Cover, mut edit: F)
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
                    Err(RequestError::Api(
                        ApiError::WrongFileId
                        | ApiError::WrongFileIdOrUrl
                        | ApiError::FileIdInvalid,
                    )) => {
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
        if let Ok(Ok(sent)) = tokio::time::timeout(COVER_TIMEOUT, attempt).await
            && let Some(size) = sent.photo().and_then(|sizes| sizes.last())
            && let Ok(mut files) = self.files.lock()
        {
            files.insert(key, size.file.id.clone());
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
    if let Some(caption) = post.scene_caption()
        && let Some(cover) = resolution
            .next_scene_intro
            .as_deref()
            .and_then(Cover::for_scene_intro)
        && let Some(next) = &resolution.next_window
        && let Ok(Some(active)) = ctx
            .coordinator
            .storage
            .get_open_window(&next.campaign_id)
            .await
        && active.id == next.id
        && active.status == WindowStatus::Open
    {
        decorate(ctx, bot, sent, caption, keyboard, cover).await;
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
    ctx.illustrations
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
            Cover::for_scene_intro("Под каменной аркой развилка. Внизу тёмный ход, справа мост."),
            Some(Cover::StoneArch),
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
}
