use super::*;
use dnd_ai::mock::MockLlmProvider;
use dnd_ai::provider::{CompletionResponse, ToolCall};
use dnd_domain::scenario::starter_oneshot_ashen_dawn;
use dnd_domain::window::WindowPreset;
use dnd_engine::TurnCoordinator;
use dnd_storage::{Storage, sqlite::SqliteStorage};
use dnd_telemetry::Metrics;
use serde_json::Value;
use std::sync::Arc;
use teloxide::{Bot, prelude::RequesterExt as _};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;

async fn telegram_stub(
    listener: TcpListener,
    chat: Value,
    sent: tokio::sync::mpsc::UnboundedSender<Value>,
) {
    let mut message_id = 20;
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let path = line.split_whitespace().nth(1).unwrap().to_ascii_lowercase();
        let mut size = 0;
        loop {
            line.clear();
            assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                size = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; size];
        reader.read_exact(&mut body).await.unwrap();
        let mut payload: Value = serde_json::from_slice(&body).unwrap();
        let result = if path.ends_with("/sendmessage") {
            if payload.get("ephemeral_message_parameters").is_some() {
                json!({"message_id": 0, "ephemeral_message_id": 1, "date": 1, "chat": chat, "text": payload["text"]})
            } else {
                message_id += 1;
                payload["sent_id"] = json!(message_id);
                json!({"message_id": message_id, "date": 1, "chat": chat, "text": payload["text"]})
            }
        } else if path.ends_with("/editmessagereplymarkup") {
            json!({"message_id": payload["message_id"], "date": 1, "chat": chat, "text": "Карточка"})
        } else {
            assert!(path.ends_with("/answercallbackquery"), "{path}");
            json!(true)
        };
        sent.send(payload).unwrap();
        let body = json!({"ok": true, "result": result}).to_string();
        let wire = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        reader.get_mut().write_all(wire.as_bytes()).await.unwrap();
    }
}

struct TestBot {
    bot: TgBot,
    ctx: Arc<BotContext>,
    chat: Value,
    wire: tokio::sync::mpsc::UnboundedReceiver<Value>,
    server: tokio::task::JoinHandle<()>,
}

impl TestBot {
    async fn new(chat: Value) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, wire) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(telegram_stub(listener, chat.clone(), tx));
        let storage = SqliteStorage::new("sqlite::memory:").await.unwrap();
        storage.migrate().await.unwrap();
        let response = CompletionResponse {
            text: None,
            tool_calls: vec![ToolCall {
                id: "stakes".into(),
                name: "propose_stakes".into(),
                extra_content: None,
                arguments: json!({"understood_intent": "Расспросить людей", "dc": 15, "ability": "cha", "failure_cost": "ЛИЧНАЯ ЦЕНА", "safe_fallback": "ЛИЧНЫЙ ОБХОД"}),
            }],
            finish_reason: None,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            reasoning_tokens: 0,
        };
        let coordinator = Arc::new(TurnCoordinator::new(
            Arc::new(storage),
            Arc::new(MockLlmProvider::new(vec![response; 1])),
            "mock".to_owned(),
            starter_oneshot_ashen_dawn(),
        ));
        let metrics = Arc::new(Metrics::new("test", "sqlite"));
        let short = chat["id"].as_i64().unwrap() < 0;
        let ctx = Arc::new(
            BotContext::new(coordinator, metrics.clone()).with_short_delivery_enabled(short),
        );
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let inner = Bot::with_client("123:test", client.clone()).set_api_url(url.parse().unwrap());
        let raw = tg_raw::TgRaw::new(
            client,
            &url,
            "123:test",
            Arc::new(crate::MetricsRawObserver { metrics }),
        );
        let bot = tg_raw::StyledBot::new(inner, raw, Arc::new(crate::IronscribeButtonPolicy))
            .throttle(teloxide::adaptors::throttle::Limits::default());
        Self {
            bot,
            ctx,
            chat,
            wire,
            server,
        }
    }

    fn query(&self, user: i64, data: &str, topic: Option<i32>, message_id: i64) -> CallbackQuery {
        let mut message =
            json!({"message_id":message_id, "date":1, "chat": self.chat, "text":"Сцена"});
        if let Some(topic) = topic {
            message["is_topic_message"] = json!(true);
            message["message_thread_id"] = json!(topic);
        }
        serde_json::from_value(json!({"id": uuid::Uuid::new_v4().to_string(),
            "from": {"id":user,"is_bot":false,"first_name":"Test"},
            "chat_instance":"test","data":data,"message":message}))
        .unwrap()
    }

    async fn click(&self, data: &str, user: i64, topic: Option<i32>) {
        let query = self.query(user, data, topic, 21);
        crate::bot::handle_callback(self.bot.clone(), query, self.ctx.clone())
            .await
            .unwrap();
    }

    fn requests(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.wire.try_recv().ok()).collect()
    }
}

impl Drop for TestBot {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn find_button<'a>(message: &'a Value, label: &str) -> &'a str {
    message["reply_markup"]["inline_keyboard"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row.as_array().unwrap())
        .find(|button| button["text"] == label)
        .unwrap()["callback_data"]
        .as_str()
        .unwrap()
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn published_buttons_execute_once_and_keep_group_stakes_private() {
    for chat in [
        json!({"id":10,"type":"private","first_name":"Test"}),
        json!({"id":-100,"type":"supergroup","title":"Test","is_forum":true}),
    ] {
        let chat_id = chat["id"].as_i64().unwrap();
        let target = ChatTarget::from_db(chat_id, None);
        let mut api = TestBot::new(chat).await;
        let (campaign, window) = api
            .ctx
            .coordinator
            .start_oneshot(
                chat_id,
                None,
                UserId(10),
                WindowPreset::LiveEvening15m,
                now_ms(),
            )
            .await
            .unwrap();
        crate::delivery::send_started_oneshot(
            &api.bot,
            target,
            &api.ctx,
            &campaign,
            &window,
            chat_id > 0,
            now_ms(),
        )
        .await
        .unwrap();
        let published = api.requests().pop().unwrap();
        let ask = find_button(&published, "Расспросить");
        let more = find_button(&published, "Еще");
        api.click(more, 10, None).await;
        let reqs = api.requests();
        let extra = reqs
            .iter()
            .find(|r| r.get("ephemeral_message_parameters").is_some() || r.get("sent_id").is_some())
            .cloned()
            .unwrap();
        if chat_id < 0 {
            assert!(!extra["ephemeral_message_parameters"].is_null());
        }
        let scout = find_button(&extra, "Осмотреть сцену");
        assert!(scout.starts_with(ACTION_PREFIX));
        assert!(
            extra["text"]
                .as_str()
                .unwrap()
                .contains("Дополнительные действия")
        );
        assert!(
            api.ctx
                .coordinator
                .storage
                .get_open_window(&campaign.id)
                .await
                .unwrap()
                .unwrap()
                .slot_action_rev(UserId(10))
                .is_none()
        );
        if chat_id < 0 {
            api.click(ask, 10, Some(99)).await;
            assert_eq!(
                api.requests()[0]["text"],
                "Эта кнопка относится к другой партии или теме."
            );
        }
        let choice = if chat_id < 0 { scout } else { ask };
        tokio::join!(api.click(choice, 10, None), api.click(choice, 10, None));
        let wire = api.requests();
        let cards = wire
            .iter()
            .filter(|request| request.get("sent_id").is_some())
            .collect::<Vec<_>>();
        assert_eq!(cards.len(), 1, "{wire:?}");
        let card = cards[0];
        assert!(card["text"].as_str().unwrap().contains("Заявка принята"));
        assert!(card["text"].as_str().unwrap().contains(if chat_id < 0 {
            "осматриваю сцену"
        } else {
            "Расспрашиваю собеседников"
        }));
        if chat_id < 0 {
            assert!(!card.to_string().contains("ЛИЧНАЯ"));
        } else {
            assert!(card.to_string().contains("Ставки"));
            assert!(card.to_string().contains("ЛИЧНАЯ ЦЕНА"));
        }
        assert!(find_button(card, "🎲 Рискнуть").starts_with(crate::CB_PREFIX_ROLL));
        let price = find_button(card, "Цена риска");
        api.click(price, 11, None).await;
        assert!(!api.requests()[0].to_string().contains("ЛИЧНАЯ"));
        api.click(price, 10, None).await;
        assert!(
            api.requests()[0]["text"]
                .as_str()
                .unwrap()
                .contains("ЛИЧНАЯ ЦЕНА")
        );
        api.click(choice, 10, None).await;
        let repeat = api.requests();
        assert!(
            repeat
                .iter()
                .all(|request| request.get("sent_id").is_none())
        );
        if chat_id < 0 {
            api.ctx
                .coordinator
                .join_with_pregen(
                    &campaign.id,
                    UserId(11),
                    dnd_rules::pregens::PregenArchetype::Fighter,
                )
                .await
                .unwrap();
            let safe = find_button(card, "🛡 Безопасно");
            let query = api.query(10, safe, None, card["sent_id"].as_i64().unwrap());
            crate::bot::handle_callback(api.bot.clone(), query, api.ctx.clone())
                .await
                .unwrap();
            let result = api.requests();
            assert!(result.iter().any(|request| {
                request["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("Выбран безопасный вариант"))
            }));
            assert!(!format!("{result:?}").contains("ЛИЧНЫЙ ОБХОД"));
            let window = api
                .ctx
                .coordinator
                .storage
                .get_open_window(&campaign.id)
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                window.slots.get(&UserId(10)),
                Some(PlayerSlotState::ActionRecorded { ready: true, .. })
            ));
        }
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn scene_buttons_recheck_the_window_scene_and_hero() {
    let mut api = TestBot::new(json!({"id":10,"type":"private","first_name":"Test"})).await;
    let coordinator = api.ctx.coordinator.clone();
    let (campaign, original) = coordinator
        .start_oneshot(10, None, UserId(10), WindowPreset::LiveEvening15m, now_ms())
        .await
        .unwrap();
    let storage = &coordinator.storage;
    let mut party = storage.list_characters(&campaign.id).await.unwrap();
    let actions = publish_keyboard(&api.ctx, &original, &party, None)
        .await
        .unwrap();
    let label = |row: &InlineKeyboardButton| row.text.clone();
    let social = actions.inline_keyboard[0]
        .iter()
        .map(label)
        .collect::<Vec<_>>();
    assert_eq!(social, ["Расспросить", "Предложить помощь"]);
    let teloxide::types::InlineKeyboardButtonKind::CallbackData(ask) =
        &actions.inline_keyboard[0][0].kind
    else {
        panic!("expected a callback");
    };
    let mut window = original.clone();
    window.scene_id = "ambush".into();
    let changed = storage.upsert_window(&window).await.unwrap();
    let mut entry = EpistemicEntry::new(
        "trail",
        campaign.id.clone(),
        EpistemicStatus::ObservedFact,
        "Следы ведут к люку.",
        campaign.turn,
    );
    entry.kind = EntryKind::Intel;
    entry.pinned = true;
    let mut summary =
        dnd_domain::memory::EpisodeSummary::new("public-trail", campaign.id.clone(), 1);
    summary.entries.push(entry);
    storage.save_episode_summary(&summary).await.unwrap();
    let resolution = serde_json::from_value(json!({
        "window_id":"previous", "campaign_id":campaign.id, "narration":"Начался бой. Следы ведут к люку.",
        "roll_summaries":[], "next_scene_id":changed.scene_id, "next_window":changed,
        "is_campaign_finished":false, "state_changes":[]
    }))
    .unwrap();
    crate::delivery::send_resolution_parts(
        &api.bot,
        ChatTarget::from_db(10, None),
        &api.ctx,
        None,
        &resolution,
        0,
    )
    .await
    .unwrap();
    let combat = api
        .requests()
        .into_iter()
        .find(|msg| !msg["reply_markup"].is_null())
        .unwrap();
    let cover = find_button(&combat, "Искать укрытие");
    let clue = find_button(&combat, "Проверить улику");
    assert!(clue.len() <= 64);
    summary.entries[0].resolved = true;
    storage.save_episode_summary(&summary).await.unwrap();
    api.click(clue, 10, None).await;
    assert_eq!(
        api.requests()[0]["text"],
        "Эта возможность больше недоступна."
    );
    let (prefix, _) = cover.rsplit_once(':').unwrap();
    api.click(&format!("{prefix}:999"), 10, None).await;
    assert_eq!(api.requests()[0]["text"], "Это действие недоступно.");
    api.click(ask, 10, None).await;
    assert_eq!(api.requests()[0]["text"], "Эта кнопка от прошлого хода.");
    let mut window = storage
        .get_open_window(&campaign.id)
        .await
        .unwrap()
        .unwrap();
    window.scene_id = original.scene_id;
    window
        .slots
        .insert(UserId(10), PlayerSlotState::Paused { missed_streak: 1 });
    let paused = storage.upsert_window(&window).await.unwrap();
    api.click(ask, 10, None).await;
    assert!(
        api.requests()[0]["text"]
            .as_str()
            .unwrap()
            .contains("на паузе")
    );
    let mut window = paused;
    window.slots.insert(UserId(10), PlayerSlotState::Pending);
    let mut window = storage.upsert_window(&window).await.unwrap();
    party[0].hp_current = 0;
    storage.upsert_character(&party[0]).await.unwrap();
    api.click(ask, 10, None).await;
    assert!(api.requests()[0]["text"].as_str().unwrap().contains("0 HP"));
    window.status = WindowStatus::Closed;
    storage.upsert_window(&window).await.unwrap();
    api.click(ask, 10, None).await;
    assert_eq!(api.requests()[0]["text"], "Этот ход уже закрыт.");
}

#[tokio::test]
async fn long_stakes_and_missing_dc_in_group_use_ephemeral_without_dc_zero() {
    let mut api =
        TestBot::new(json!({"id":-100,"type":"supergroup","title":"Test","is_forum":true})).await;
    let (campaign, mut window) = api
        .ctx
        .coordinator
        .start_oneshot(
            -100,
            None,
            UserId(10),
            WindowPreset::LiveEvening15m,
            now_ms(),
        )
        .await
        .unwrap();
    let long_cost = "Очень длинное последствие провала. ".repeat(12);
    window.slots.insert(
        UserId(10),
        PlayerSlotState::ActionRecorded {
            text: "Осмотреться".into(),
            source_message_id: 0,
            stakes: Some(Box::new(dnd_domain::window::StakesProposal {
                understood_intent: "Тест".into(),
                check_label: Some("Внимание".into()),
                formula: None,
                difficulty_label: None,
                dc: None,
                failure_cost: long_cost.clone(),
                safe_fallback: "Отойти".into(),
                message_id: None,
                leverage_label: None,
                leverage_hook_id: None,
                is_save: false,
                formula_breakdown: None,
                chosen_branch: dnd_domain::window::StakesChoice::default(),
            })),
            stakes_message_id: None,
            confirmed: false,
            ready: false,
            action_rev: 1,
            locked_roll: None,
        },
    );
    api.ctx
        .coordinator
        .storage
        .upsert_window(&window)
        .await
        .unwrap();
    let token = short_token();
    api.ctx
        .coordinator
        .storage
        .put_ui_callback(&UiCallback {
            token: token.clone(),
            campaign_id: campaign.id,
            user_id: UserId(10),
            action_kind: "scene_stakes".into(),
            payload: json!({"window_id": window.id.0, "action_rev": 1}),
            expires_at_ms: callback_expiry_for_window(&window, now_ms()),
        })
        .await
        .unwrap();
    api.click(&format!("{STAKES_PREFIX}{token}:0"), 10, None)
        .await;
    let reqs = api.requests();
    let eph = reqs
        .iter()
        .find(|r| r.get("ephemeral_message_parameters").is_some())
        .expect("expected ephemeral stakes message");
    let text = eph["text"].as_str().unwrap();
    assert!(text.contains(long_cost.trim()), "{text}");
    assert!(!text.contains("DC 0"), "{text}");
    assert!(!text.contains("DC "), "{text}");
}

#[tokio::test]
async fn answer_toast_truncates_by_utf16_units_with_ellipsis() {
    let mut api =
        TestBot::new(json!({"id":-100,"type":"supergroup","title":"Test","is_forum":true})).await;
    for sample in ["а".repeat(250), "🎲".repeat(120)] {
        let q = api.query(10, "noop", None, 21);
        answer_toast(&api.bot, &api.ctx, &q, &sample, true).await;
    }
    let reqs = api.requests();
    assert_eq!(reqs.len(), 2);
    for req in reqs {
        let text = req["text"].as_str().unwrap();
        assert!(text.encode_utf16().count() <= 200, "{text}");
        assert!(text.ends_with('…'), "{text}");
    }
}

#[tokio::test]
async fn more_menu_recomputes_dynamic_ally_plan() {
    let mut api =
        TestBot::new(json!({"id":-100,"type":"supergroup","title":"Test","is_forum":true})).await;
    let (campaign, window) = api
        .ctx
        .coordinator
        .start_oneshot(
            -100,
            None,
            UserId(10),
            WindowPreset::LiveEvening15m,
            now_ms(),
        )
        .await
        .unwrap();
    api.ctx
        .coordinator
        .join_with_pregen(
            &campaign.id,
            UserId(11),
            dnd_rules::pregens::PregenArchetype::Fighter,
        )
        .await
        .unwrap();
    crate::delivery::send_started_oneshot(
        &api.bot,
        ChatTarget::from_db(-100, None),
        &api.ctx,
        &campaign,
        &window,
        false,
        now_ms(),
    )
    .await
    .unwrap();
    let published = api.requests().pop().unwrap();
    let more = find_button(&published, "Еще");
    let mut live = api
        .ctx
        .coordinator
        .storage
        .get_open_window(&campaign.id)
        .await
        .unwrap()
        .unwrap();
    live.record_action(UserId(11), "Прикрою дверь".into(), 99, None)
        .unwrap();
    api.ctx
        .coordinator
        .storage
        .upsert_window(&live)
        .await
        .unwrap();
    api.click(more, 10, None).await;
    let reqs = api.requests();
    let extra = reqs
        .iter()
        .find(|r| r.get("ephemeral_message_parameters").is_some())
        .expect("expected ephemeral more panel");
    let has_help = extra["reply_markup"]["inline_keyboard"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row.as_array().unwrap())
        .any(|btn| {
            btn["text"]
                .as_str()
                .is_some_and(|t| t.starts_with("Помочь"))
        });
    assert!(has_help, "{extra:?}");
}
