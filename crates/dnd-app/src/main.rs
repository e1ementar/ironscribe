use std::collections::HashMap;
use std::fmt;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use clap::Parser;
use dnd_ai::openai::{OpenAiCompatibleProvider, OpenAiConfig};
use dnd_ai::provider::{
    CompletionRequest, CompletionResponse, LlmError, LlmProvider, ProviderKind,
};
use dnd_domain::event::{GameEvent, RecordedEvent, TurnSnapshot};
use dnd_domain::memory::EpisodeSummary;
use dnd_domain::model::{Campaign, CampaignId, CharacterSheet, UserId};
use dnd_domain::scenario::{ScenarioGraph, starter_oneshot_ashen_dawn};
use dnd_domain::window::{ActionWindow, WindowId};
use dnd_engine::TurnCoordinator;
use dnd_storage::{
    BusinessStats, ChatSettings, LlmUsageRecord, LoreHit, PendingDelivery, Storage, StorageError,
    TurnCommit, TurnCommitResult, UiCallback,
};
use dnd_telegram::bot::{BotContext, run_polling};
use dnd_telegram::build_styled_bot;
use dnd_telemetry::{Metrics, TelemetryConfig, init_telemetry, start_observability_server};
use secrecy::{ExposeSecret as _, SecretString};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument as _, info, warn};

#[derive(Parser)]
#[allow(clippy::struct_excessive_bools)]
#[command(
    name = "ironscribe",
    version,
    about = "Ironscribe: AI Dungeon Master Telegram Bot in Rust"
)]
struct Cli {
    /// Database backend: sqlite or postgres
    #[arg(long, env = "DATABASE_BACKEND", default_value = "sqlite")]
    database_backend: String,

    /// Database connection URL
    #[arg(
        long,
        env = "DATABASE_URL",
        hide_env_values = true,
        default_value = "sqlite://ironscribe.db?mode=rwc"
    )]
    database_url: SecretString,

    /// Telegram bot token
    #[arg(long, env = "TELEGRAM_BOT_TOKEN", hide_env_values = true)]
    telegram_bot_token: Option<SecretString>,

    /// OpenAI-compatible LLM base URL
    #[arg(
        long,
        env = "LLM_BASE_URL",
        default_value = "https://openrouter.ai/api/v1"
    )]
    llm_base_url: String,

    /// LLM API key
    #[arg(long, env = "LLM_API_KEY", hide_env_values = true)]
    llm_api_key: Option<SecretString>,

    /// Primary DM model identifier (narration and scenario generation)
    #[arg(
        long,
        env = "LLM_MODEL_DM",
        default_value = "anthropic/claude-sonnet-4"
    )]
    llm_model_dm: String,

    /// Fast router model identifier (stakes proposals and clarifying questions; defaults to DM model)
    #[arg(long, env = "LLM_MODEL_ROUTER")]
    llm_model_router: Option<String>,

    /// Optional scenario builder model identifier (defaults to DM model)
    #[arg(long, env = "LLM_MODEL_BUILDER")]
    llm_model_builder: Option<String>,

    /// Optional reasoning effort for thinking DM models (e.g. `minimal`, `low`, `medium`)
    #[arg(long, env = "LLM_REASONING_EFFORT")]
    llm_reasoning_effort: Option<String>,

    /// Optional reasoning effort for scenario generation (`create_scenario`; defaults to `low` when `LLM_REASONING_EFFORT` is set)
    #[arg(long, env = "LLM_REASONING_EFFORT_BUILDER")]
    llm_reasoning_effort_builder: Option<String>,

    /// Optional donation/support URL shown when API balance runs out and in `/start` / `/rules`
    #[arg(long, env = "DONATE_URL")]
    donate_url: Option<String>,

    /// Optional Telegram chat ID for admin alerts (e.g. when LLM API balance/quota is exhausted)
    #[arg(long, env = "ADMIN_ALERT_CHAT_ID")]
    admin_alert_chat_id: Option<i64>,

    /// Optional Telegram forum topic/thread ID for admin alerts
    #[arg(long, env = "ADMIN_ALERT_THREAD_ID")]
    admin_alert_thread_id: Option<i32>,

    /// Allow private/localhost LLM URLs (e.g. local Ollama/vLLM)
    #[arg(long, env = "LLM_ALLOW_PRIVATE_URLS", default_value_t = false)]
    llm_allow_private_urls: bool,

    /// Optional HTTP/HTTPS proxy URL for Telegram and LLM requests
    #[arg(long, env = "HTTPS_PROXY", hide_env_values = true)]
    https_proxy: Option<SecretString>,

    /// Optional dedicated proxy URL for Telegram API (overrides `HTTPS_PROXY` for Telegram)
    #[arg(long, env = "TELEGRAM_PROXY", hide_env_values = true)]
    telegram_proxy: Option<SecretString>,

    /// Log output format: pretty or json (use json for Alloy/Loki)
    #[arg(long, env = "LOG_FORMAT", default_value = "pretty")]
    log_format: String,

    /// Bind address for `/metrics`, `/healthz`, and `/admin/stats`
    #[arg(long, env = "METRICS_BIND", default_value = "127.0.0.1:9096")]
    metrics_bind: SocketAddr,

    /// Optional OpenTelemetry OTLP HTTP traces endpoint (e.g. Tempo)
    #[arg(long, env = "OTEL_EXPORTER_OTLP_ENDPOINT")]
    otel_endpoint: Option<String>,

    /// Service name for `OTel` traces
    #[arg(long, env = "OTEL_SERVICE_NAME", default_value = "ironscribe")]
    otel_service_name: String,

    /// Deployment environment label for `OTel` and `GlitchTip`/Sentry
    #[arg(long, env = "DEPLOYMENT_ENVIRONMENT", default_value = "production")]
    deployment_environment: String,

    /// Optional Sentry / `GlitchTip` DSN for error tracking
    #[arg(long, env = "SENTRY_DSN", hide_env_values = true)]
    sentry_dsn: Option<SecretString>,

    /// Bearer token required to read `/admin/stats` (fail-closed when unset)
    #[arg(long, env = "ADMIN_STATS_TOKEN", hide_env_values = true)]
    admin_stats_token: Option<SecretString>,

    /// Explicitly allow unauthenticated `/admin/stats` on loopback only
    #[arg(long, env = "ADMIN_STATS_INSECURE", default_value_t = false)]
    admin_stats_insecure: bool,

    /// Include chat titles and raw private chat IDs in logs and `/admin/stats` (`false` redacts PII)
    #[arg(long, env = "LOG_PII", default_value_t = false)]
    log_pii: bool,

    /// Optional secret key for deterministic HMAC-SHA256 pseudonymization of private chat IDs when `LOG_PII=false`
    #[arg(long, env = "PII_PSEUDONYM_KEY", hide_env_values = true)]
    pii_pseudonym_key: Option<SecretString>,

    /// Run database migrations and exit
    #[arg(long, default_value_t = false)]
    migrate_only: bool,

    /// Probe local `/healthz` endpoint and exit 0 (healthy) or 1 (unhealthy) for container `HEALTHCHECK`
    #[arg(long, default_value_t = false)]
    healthcheck: bool,
}

impl fmt::Debug for Cli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Cli")
            .field("database_backend", &self.database_backend)
            .field("database_url", &"[REDACTED]")
            .field("telegram_bot_token", &"[REDACTED]")
            .field("llm_base_url", &self.llm_base_url)
            .field("llm_api_key", &"[REDACTED]")
            .field("llm_model_dm", &self.llm_model_dm)
            .field("llm_model_router", &self.llm_model_router)
            .field("llm_model_builder", &self.llm_model_builder)
            .field("metrics_bind", &self.metrics_bind)
            .field("log_format", &self.log_format)
            .field("log_pii", &self.log_pii)
            .field("admin_stats_insecure", &self.admin_stats_insecure)
            .finish_non_exhaustive()
    }
}

fn classify_db_err(err: &StorageError) -> (bool, bool) {
    let is_conflict = matches!(err, StorageError::VersionConflict { .. });
    let is_busy = matches!(
        err,
        StorageError::Database(db_err)
            if {
                let s = db_err.to_string().to_ascii_lowercase();
                s.contains("locked") || s.contains("busy")
            }
    );
    (is_conflict, is_busy)
}

struct InstrumentedStorage {
    inner: Arc<dyn Storage>,
    metrics: Arc<Metrics>,
}

impl InstrumentedStorage {
    fn observe<T>(
        &self,
        op: &'static str,
        t0: Instant,
        res: dnd_storage::Result<T>,
    ) -> dnd_storage::Result<T> {
        let elapsed = t0.elapsed().as_secs_f64();
        let (is_conflict, is_busy) = res.as_ref().err().map_or((false, false), classify_db_err);
        self.metrics.record_db_op(op, elapsed, is_conflict, is_busy);
        res
    }
}

#[async_trait]
impl Storage for InstrumentedStorage {
    async fn migrate(&self) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe("migrate", t0, self.inner.migrate().await)
    }
    async fn upsert_campaign(&self, campaign: &Campaign) -> dnd_storage::Result<Campaign> {
        let t0 = Instant::now();
        self.observe(
            "upsert_campaign",
            t0,
            self.inner.upsert_campaign(campaign).await,
        )
    }
    async fn create_oneshot(
        &self,
        campaign: &Campaign,
        hero: &CharacterSheet,
        window: &ActionWindow,
        scenario: &ScenarioGraph,
        previous: Option<&Campaign>,
        replaced: Option<&ActionWindow>,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "create_oneshot",
            t0,
            self.inner
                .create_oneshot(campaign, hero, window, scenario, previous, replaced)
                .await,
        )
    }
    async fn get_campaign(&self, id: &CampaignId) -> dnd_storage::Result<Option<Campaign>> {
        let t0 = Instant::now();
        self.observe("get_campaign", t0, self.inner.get_campaign(id).await)
    }
    async fn get_campaign_by_chat(&self, chat_id: i64) -> dnd_storage::Result<Option<Campaign>> {
        let t0 = Instant::now();
        self.observe(
            "get_campaign_by_chat",
            t0,
            self.inner.get_campaign_by_chat(chat_id).await,
        )
    }
    async fn migrate_chat_id(&self, id: &CampaignId, new_chat_id: i64) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "migrate_chat_id",
            t0,
            self.inner.migrate_chat_id(id, new_chat_id).await,
        )
    }
    async fn migrate_chat(&self, old_chat_id: i64, new_chat_id: i64) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "migrate_chat",
            t0,
            self.inner.migrate_chat(old_chat_id, new_chat_id).await,
        )
    }
    async fn commit_turn_resolution(
        &self,
        commit: &TurnCommit,
    ) -> dnd_storage::Result<TurnCommitResult> {
        let t0 = Instant::now();
        self.observe(
            "commit_turn_resolution",
            t0,
            self.inner.commit_turn_resolution(commit).await,
        )
    }
    async fn upsert_character(&self, sheet: &CharacterSheet) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "upsert_character",
            t0,
            self.inner.upsert_character(sheet).await,
        )
    }
    async fn list_characters(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Vec<CharacterSheet>> {
        let t0 = Instant::now();
        self.observe(
            "list_characters",
            t0,
            self.inner.list_characters(campaign_id).await,
        )
    }
    async fn append_event(&self, event: &GameEvent, at_ms: u64) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "append_event",
            t0,
            self.inner.append_event(event, at_ms).await,
        )
    }
    async fn list_events(
        &self,
        campaign_id: &CampaignId,
        after_seq: u64,
        limit: i64,
    ) -> dnd_storage::Result<Vec<RecordedEvent>> {
        let t0 = Instant::now();
        self.observe(
            "list_events",
            t0,
            self.inner.list_events(campaign_id, after_seq, limit).await,
        )
    }
    async fn list_recent_events(
        &self,
        campaign_id: &CampaignId,
        limit: i64,
    ) -> dnd_storage::Result<Vec<RecordedEvent>> {
        let t0 = Instant::now();
        self.observe(
            "list_recent_events",
            t0,
            self.inner.list_recent_events(campaign_id, limit).await,
        )
    }
    async fn save_snapshot(&self, snapshot: &TurnSnapshot) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "save_snapshot",
            t0,
            self.inner.save_snapshot(snapshot).await,
        )
    }
    async fn pop_latest_snapshot(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<TurnSnapshot>> {
        let t0 = Instant::now();
        self.observe(
            "pop_latest_snapshot",
            t0,
            self.inner.pop_latest_snapshot(campaign_id).await,
        )
    }
    async fn add_lore(
        &self,
        campaign_id: &CampaignId,
        title: &str,
        body: &str,
        is_secret: bool,
    ) -> dnd_storage::Result<i64> {
        let t0 = Instant::now();
        self.observe(
            "add_lore",
            t0,
            self.inner
                .add_lore(campaign_id, title, body, is_secret)
                .await,
        )
    }
    async fn search_lore(
        &self,
        campaign_id: &CampaignId,
        query: &str,
        include_secret: bool,
    ) -> dnd_storage::Result<Vec<LoreHit>> {
        let t0 = Instant::now();
        self.observe(
            "search_lore",
            t0,
            self.inner
                .search_lore(campaign_id, query, include_secret)
                .await,
        )
    }
    async fn upsert_window(&self, window: &ActionWindow) -> dnd_storage::Result<ActionWindow> {
        let t0 = Instant::now();
        self.observe("upsert_window", t0, self.inner.upsert_window(window).await)
    }
    async fn get_open_window(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<ActionWindow>> {
        let t0 = Instant::now();
        self.observe(
            "get_open_window",
            t0,
            self.inner.get_open_window(campaign_id).await,
        )
    }
    async fn get_last_closed_window(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<ActionWindow>> {
        let t0 = Instant::now();
        self.observe(
            "get_last_closed_window",
            t0,
            self.inner.get_last_closed_window(campaign_id).await,
        )
    }
    async fn get_current_scene_id(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<String>> {
        let t0 = Instant::now();
        self.observe(
            "get_current_scene_id",
            t0,
            self.inner.get_current_scene_id(campaign_id).await,
        )
    }
    async fn list_expired_open_windows(
        &self,
        now_ms: u64,
    ) -> dnd_storage::Result<Vec<ActionWindow>> {
        let t0 = Instant::now();
        self.observe(
            "list_expired_open_windows",
            t0,
            self.inner.list_expired_open_windows(now_ms).await,
        )
    }
    async fn list_windows_needing_reminder(
        &self,
        now_ms: u64,
        horizon_ms: u64,
    ) -> dnd_storage::Result<Vec<ActionWindow>> {
        let t0 = Instant::now();
        self.observe(
            "list_windows_needing_reminder",
            t0,
            self.inner
                .list_windows_needing_reminder(now_ms, horizon_ms)
                .await,
        )
    }
    async fn close_open_windows_for_campaign(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "close_open_windows_for_campaign",
            t0,
            self.inner
                .close_open_windows_for_campaign(campaign_id)
                .await,
        )
    }
    async fn mark_window_reminded(
        &self,
        campaign_id: &CampaignId,
        window_id: &WindowId,
    ) -> dnd_storage::Result<bool> {
        let t0 = Instant::now();
        self.observe(
            "mark_window_reminded",
            t0,
            self.inner
                .mark_window_reminded(campaign_id, window_id)
                .await,
        )
    }
    async fn set_window_scoreboard_message(
        &self,
        campaign_id: &CampaignId,
        window_id: &WindowId,
        message_id: i32,
    ) -> dnd_storage::Result<bool> {
        let t0 = Instant::now();
        self.observe(
            "set_window_scoreboard_message",
            t0,
            self.inner
                .set_window_scoreboard_message(campaign_id, window_id, message_id)
                .await,
        )
    }
    async fn clear_window_stakes_messages(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "clear_window_stakes_messages",
            t0,
            self.inner.clear_window_stakes_messages(campaign_id).await,
        )
    }
    async fn close(&self) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe("close", t0, self.inner.close().await)
    }
    async fn save_episode_summary(&self, summary: &EpisodeSummary) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "save_episode_summary",
            t0,
            self.inner.save_episode_summary(summary).await,
        )
    }
    async fn get_latest_episode_summary(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<EpisodeSummary>> {
        let t0 = Instant::now();
        self.observe(
            "get_latest_episode_summary",
            t0,
            self.inner.get_latest_episode_summary(campaign_id).await,
        )
    }
    async fn put_ui_callback(&self, cb: &UiCallback) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe("put_ui_callback", t0, self.inner.put_ui_callback(cb).await)
    }
    async fn get_ui_callback(
        &self,
        token: &str,
        now_ms: u64,
    ) -> dnd_storage::Result<Option<UiCallback>> {
        let t0 = Instant::now();
        self.observe(
            "get_ui_callback",
            t0,
            self.inner.get_ui_callback(token, now_ms).await,
        )
    }
    async fn consume_ui_callback(
        &self,
        token: &str,
        user: UserId,
        expected_action_kind: &str,
        now_ms: u64,
    ) -> dnd_storage::Result<Option<UiCallback>> {
        let t0 = Instant::now();
        self.observe(
            "consume_ui_callback",
            t0,
            self.inner
                .consume_ui_callback(token, user, expected_action_kind, now_ms)
                .await,
        )
    }
    async fn extend_window_callbacks(
        &self,
        campaign_id: &CampaignId,
        new_expires_at_ms: u64,
    ) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "extend_window_callbacks",
            t0,
            self.inner
                .extend_window_callbacks(campaign_id, new_expires_at_ms)
                .await,
        )
    }
    async fn consume_oneshot_confirmation(
        &self,
        token: &str,
        user: UserId,
        now_ms: u64,
    ) -> dnd_storage::Result<bool> {
        let t0 = Instant::now();
        self.observe(
            "consume_oneshot_confirmation",
            t0,
            self.inner
                .consume_oneshot_confirmation(token, user, now_ms)
                .await,
        )
    }
    async fn prune_expired_callbacks(&self, now_ms: u64) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "prune_expired_callbacks",
            t0,
            self.inner.prune_expired_callbacks(now_ms).await,
        )
    }
    async fn ping(&self) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe("ping", t0, self.inner.ping().await)
    }
    async fn upsert_bot_chat(
        &self,
        chat_id: i64,
        chat_type: &str,
        title: Option<&str>,
        status: &str,
        now_ms: u64,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "upsert_bot_chat",
            t0,
            self.inner
                .upsert_bot_chat(chat_id, chat_type, title, status, now_ms)
                .await,
        )
    }
    async fn increment_chat_activity(
        &self,
        chat_id: i64,
        turns_delta: i64,
        rolls_delta: i64,
        commands_delta: i64,
        now_ms: u64,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "increment_chat_activity",
            t0,
            self.inner
                .increment_chat_activity(chat_id, turns_delta, rolls_delta, commands_delta, now_ms)
                .await,
        )
    }
    async fn get_business_stats(&self, now_ms: u64) -> dnd_storage::Result<BusinessStats> {
        let t0 = Instant::now();
        self.observe(
            "get_business_stats",
            t0,
            self.inner.get_business_stats(now_ms).await,
        )
    }
    async fn get_chat_settings(&self, chat_id: i64) -> dnd_storage::Result<ChatSettings> {
        let t0 = Instant::now();
        self.observe(
            "get_chat_settings",
            t0,
            self.inner.get_chat_settings(chat_id).await,
        )
    }
    async fn set_chat_cleanup_secs(&self, chat_id: i64, secs: u64) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "set_chat_cleanup_secs",
            t0,
            self.inner.set_chat_cleanup_secs(chat_id, secs).await,
        )
    }
    async fn set_chat_changelog_enabled(
        &self,
        chat_id: i64,
        enabled: bool,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "set_chat_changelog_enabled",
            t0,
            self.inner
                .set_chat_changelog_enabled(chat_id, enabled)
                .await,
        )
    }
    async fn set_campaign_thread_id(
        &self,
        id: &CampaignId,
        thread_id: Option<i32>,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "set_campaign_thread_id",
            t0,
            self.inner.set_campaign_thread_id(id, thread_id).await,
        )
    }
    async fn set_chat_changelog_thread(
        &self,
        chat_id: i64,
        thread_id: Option<i32>,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "set_chat_changelog_thread",
            t0,
            self.inner
                .set_chat_changelog_thread(chat_id, thread_id)
                .await,
        )
    }
    async fn list_chats_needing_changelog(
        &self,
        current_version: &str,
    ) -> dnd_storage::Result<Vec<(i64, Option<i32>)>> {
        let t0 = Instant::now();
        self.observe(
            "list_chats_needing_changelog",
            t0,
            self.inner
                .list_chats_needing_changelog(current_version)
                .await,
        )
    }
    async fn mark_chat_left(&self, chat_id: i64) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_chat_left",
            t0,
            self.inner.mark_chat_left(chat_id).await,
        )
    }
    async fn mark_chat_changelog_announced(
        &self,
        chat_id: i64,
        version: &str,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_chat_changelog_announced",
            t0,
            self.inner
                .mark_chat_changelog_announced(chat_id, version)
                .await,
        )
    }
    async fn enqueue_pending_delivery(
        &self,
        delivery: &PendingDelivery,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "enqueue_pending_delivery",
            t0,
            self.inner.enqueue_pending_delivery(delivery).await,
        )
    }
    async fn list_due_deliveries(
        &self,
        now_ms: u64,
        max_attempts: u32,
        limit: i64,
    ) -> dnd_storage::Result<Vec<PendingDelivery>> {
        let t0 = Instant::now();
        self.observe(
            "list_due_deliveries",
            t0,
            self.inner
                .list_due_deliveries(now_ms, max_attempts, limit)
                .await,
        )
    }
    async fn claim_due_deliveries(
        &self,
        now_ms: u64,
        lease_ms: u64,
        max_attempts: u32,
        limit: i64,
    ) -> dnd_storage::Result<Vec<PendingDelivery>> {
        let t0 = Instant::now();
        self.observe(
            "claim_due_deliveries",
            t0,
            self.inner
                .claim_due_deliveries(now_ms, lease_ms, max_attempts, limit)
                .await,
        )
    }
    async fn mark_delivery_progress(&self, id: &str, sent_parts: u32) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_delivery_progress",
            t0,
            self.inner.mark_delivery_progress(id, sent_parts).await,
        )
    }
    async fn mark_delivery_succeeded(&self, id: &str, now_ms: u64) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_delivery_succeeded",
            t0,
            self.inner.mark_delivery_succeeded(id, now_ms).await,
        )
    }
    async fn mark_delivery_failed(
        &self,
        id: &str,
        next_attempt_at_ms: u64,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_delivery_failed",
            t0,
            self.inner
                .mark_delivery_failed(id, next_attempt_at_ms)
                .await,
        )
    }
    async fn mark_delivery_dead(&self, id: &str) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "mark_delivery_dead",
            t0,
            self.inner.mark_delivery_dead(id).await,
        )
    }
    async fn prune_delivered_outbox(&self, older_than_ms: u64) -> dnd_storage::Result<u64> {
        let t0 = Instant::now();
        self.observe(
            "prune_delivered_outbox",
            t0,
            self.inner.prune_delivered_outbox(older_than_ms).await,
        )
    }
    async fn save_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
        scenario: &ScenarioGraph,
    ) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "save_campaign_scenario",
            t0,
            self.inner
                .save_campaign_scenario(campaign_id, scenario)
                .await,
        )
    }
    async fn get_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
    ) -> dnd_storage::Result<Option<ScenarioGraph>> {
        let t0 = Instant::now();
        self.observe(
            "get_campaign_scenario",
            t0,
            self.inner.get_campaign_scenario(campaign_id).await,
        )
    }
    async fn list_recent_chat_scenarios(
        &self,
        chat_id: i64,
        limit: i64,
    ) -> dnd_storage::Result<Vec<ScenarioGraph>> {
        let t0 = Instant::now();
        self.observe(
            "list_recent_chat_scenarios",
            t0,
            self.inner.list_recent_chat_scenarios(chat_id, limit).await,
        )
    }
    async fn record_llm_usage(&self, rec: &LlmUsageRecord) -> dnd_storage::Result<()> {
        let t0 = Instant::now();
        self.observe(
            "record_llm_usage",
            t0,
            self.inner.record_llm_usage(rec).await,
        )
    }
    async fn get_llm_usage_summary(&self, days: i64) -> dnd_storage::Result<Vec<LlmUsageRecord>> {
        let t0 = Instant::now();
        self.observe(
            "get_llm_usage_summary",
            t0,
            self.inner.get_llm_usage_summary(days).await,
        )
    }
}

fn classify_llm_error_kind(err: &LlmError) -> &'static str {
    match err {
        LlmError::BillingExhausted(_) => "billing",
        LlmError::QuotaExceeded => "quota",
        LlmError::Truncated(_) => "truncated",
        LlmError::InvalidResponse(raw) if raw.contains("429") => "rate_limit",
        LlmError::InvalidResponse(_) => "invalid_response",
        LlmError::Http(raw) if raw.is_timeout() => "timeout",
        LlmError::Http(_) => "http",
    }
}

struct InstrumentedLlmProvider {
    inner: OpenAiCompatibleProvider,
    metrics: Arc<Metrics>,
    usage_tx: mpsc::Sender<LlmUsageRecord>,
}

struct InflightGuard(Arc<Metrics>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.0.dec_llm_inflight();
    }
}

#[async_trait]
impl LlmProvider for InstrumentedLlmProvider {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let model = request.model.clone();
        let stage = request.stage.as_str();
        let chat_id = request.chat_id.unwrap_or(0);
        self.metrics.inc_llm_inflight();
        let _inflight = InflightGuard(self.metrics.clone());
        let t0 = Instant::now();
        let span = tracing::info_span!(
            "llm.complete",
            model = %model,
            stage = stage,
            chat_id = dnd_telemetry::redact_chat_id_for_log(chat_id),
            otel.status_code = tracing::field::Empty,
        );
        let metrics = self.metrics.clone();
        let usage_tx = self.usage_tx.clone();
        let inner = &self.inner;

        async move {
            let res = inner.complete(request).await;
            let elapsed = t0.elapsed().as_secs_f64();
            let day_utc = Utc::now().format("%Y-%m-%d").to_string();
            let bucket = dnd_telemetry::bucket_model_name(&model).to_owned();
            match &res {
                Ok(resp) => {
                    let est_cost_micros = metrics.record_llm_call_with_error(
                        &model,
                        stage,
                        true,
                        None,
                        elapsed,
                        resp.input_tokens,
                        resp.output_tokens,
                        resp.cached_tokens,
                        resp.reasoning_tokens,
                    );
                    let _ = usage_tx.try_send(LlmUsageRecord {
                        chat_id,
                        chat_title: None,
                        day_utc,
                        model: bucket,
                        stage: stage.to_owned(),
                        calls: 1,
                        errors: 0,
                        input_tokens: i64::from(resp.input_tokens),
                        output_tokens: i64::from(resp.output_tokens),
                        cached_tokens: i64::from(resp.cached_tokens),
                        reasoning_tokens: i64::from(resp.reasoning_tokens),
                        est_cost_micros,
                    });
                }
                Err(err) => {
                    tracing::Span::current().record("otel.status_code", "ERROR");
                    let err_kind = classify_llm_error_kind(err);
                    let _ = metrics.record_llm_call_with_error(
                        &model,
                        stage,
                        false,
                        Some(err_kind),
                        elapsed,
                        0,
                        0,
                        0,
                        0,
                    );
                    let _ = usage_tx.try_send(LlmUsageRecord {
                        chat_id,
                        chat_title: None,
                        day_utc,
                        model: bucket,
                        stage: stage.to_owned(),
                        calls: 1,
                        errors: 1,
                        input_tokens: 0,
                        output_tokens: 0,
                        cached_tokens: 0,
                        reasoning_tokens: 0,
                        est_cost_micros: 0,
                    });
                }
            }
            res
        }
        .instrument(span)
        .await
    }
}

type UsageAggKey = (i64, String, String, String);

const MAX_USAGE_FLUSH_RETRIES: u32 = 3;

async fn flush_usage_batch(
    storage: &Arc<dyn Storage>,
    batch: &mut HashMap<UsageAggKey, LlmUsageRecord>,
    failures: &mut HashMap<UsageAggKey, u32>,
) {
    let drained: Vec<(UsageAggKey, LlmUsageRecord)> = batch.drain().collect();
    for (key, rec) in drained {
        match storage.record_llm_usage(&rec).await {
            Ok(()) => {
                failures.remove(&key);
            }
            Err(err) => {
                let count = failures.entry(key.clone()).or_insert(0);
                *count += 1;
                if *count < MAX_USAGE_FLUSH_RETRIES {
                    warn!(
                        error = %err,
                        attempt = *count,
                        "failed to flush llm_usage_daily record; re-queueing for retry"
                    );
                    merge_usage(batch, rec);
                } else {
                    warn!(
                        error = %err,
                        attempts = *count,
                        "dropping llm_usage_daily record after repeated flush failures"
                    );
                    failures.remove(&key);
                }
            }
        }
    }
}

fn spawn_usage_aggregator(
    storage: Arc<dyn Storage>,
    mut rx: mpsc::Receiver<LlmUsageRecord>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut batch: HashMap<UsageAggKey, LlmUsageRecord> = HashMap::new();
        let mut failures: HashMap<UsageAggKey, u32> = HashMap::new();
        let mut ticker = tokio::time::interval(Duration::from_secs(5));
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    if !batch.is_empty() {
                        flush_usage_batch(&storage, &mut batch, &mut failures).await;
                    }
                }
                maybe = rx.recv() => {
                    let Some(rec) = maybe else {
                        flush_usage_batch(&storage, &mut batch, &mut failures).await;
                        return;
                    };
                    merge_usage(&mut batch, rec);
                    if batch.len() >= 64 {
                        flush_usage_batch(&storage, &mut batch, &mut failures).await;
                    }
                }
            }
        }
    })
}

fn merge_usage(batch: &mut HashMap<UsageAggKey, LlmUsageRecord>, rec: LlmUsageRecord) {
    let key = (
        rec.chat_id,
        rec.day_utc.clone(),
        rec.model.clone(),
        rec.stage.clone(),
    );
    batch
        .entry(key)
        .and_modify(|acc| {
            acc.calls = acc.calls.saturating_add(rec.calls);
            acc.errors = acc.errors.saturating_add(rec.errors);
            acc.input_tokens = acc.input_tokens.saturating_add(rec.input_tokens);
            acc.output_tokens = acc.output_tokens.saturating_add(rec.output_tokens);
            acc.cached_tokens = acc.cached_tokens.saturating_add(rec.cached_tokens);
            acc.reasoning_tokens = acc.reasoning_tokens.saturating_add(rec.reasoning_tokens);
            acc.est_cost_micros = acc.est_cost_micros.saturating_add(rec.est_cost_micros);
        })
        .or_insert(rec);
}

fn run_local_healthcheck(bind: SocketAddr) -> bool {
    let probe_addr = match bind {
        SocketAddr::V4(v4) if v4.ip().is_unspecified() => {
            SocketAddr::from(([127, 0, 0, 1], v4.port()))
        }
        SocketAddr::V6(v6) if v6.ip().is_unspecified() => {
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, v6.port()))
        }
        explicit => explicit,
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&probe_addr, Duration::from_secs(2)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    if stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 64];
    let Ok(n) = stream.read(&mut buf) else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..n]);
    head.starts_with("HTTP/1.1 200") || head.starts_with("HTTP/1.0 200")
}

fn spawn_shutdown_watcher(cancel: CancellationToken) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("install SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => info!("Received SIGINT, initiating graceful shutdown"),
                _ = sigterm.recv() => info!("Received SIGTERM, initiating graceful shutdown"),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
            info!("Received Ctrl+C, initiating graceful shutdown");
        }
        cancel.cancel();
    });
}

fn non_empty_secret(raw: Option<&SecretString>) -> Option<String> {
    raw.map(|s| s.expose_secret().trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[allow(clippy::too_many_lines)]
async fn run_app(cli: Cli, version: String) -> Result<()> {
    info!(
        backend = %cli.database_backend,
        version = %version,
        "Starting ironscribe"
    );

    let metrics = Arc::new(Metrics::new(&version, &cli.database_backend));
    let raw_storage =
        dnd_storage::connect(&cli.database_backend, cli.database_url.expose_secret()).await?;
    let storage: Arc<dyn Storage> = Arc::new(InstrumentedStorage {
        inner: raw_storage,
        metrics: metrics.clone(),
    });
    storage.migrate().await?;
    info!("Database migrations complete");

    if cli.migrate_only {
        let _ = storage.close().await;
        return Ok(());
    }

    let cancel = CancellationToken::new();
    spawn_shutdown_watcher(cancel.clone());

    let obs_handle = start_observability_server(
        cli.metrics_bind,
        storage.clone(),
        metrics.clone(),
        non_empty_secret(cli.admin_stats_token.as_ref()),
        cli.admin_stats_insecure,
        cancel.clone(),
    )
    .await?;

    let bot_token = non_empty_secret(cli.telegram_bot_token.as_ref())
        .ok_or_else(|| anyhow::anyhow!("TELEGRAM_BOT_TOKEN is required"))?;
    let llm_api_key = cli
        .llm_api_key
        .filter(|s| !s.expose_secret().trim().is_empty())
        .ok_or_else(|| anyhow::anyhow!("LLM_API_KEY is required"))?;

    let scenario = starter_oneshot_ashen_dawn();
    scenario
        .validate()
        .map_err(|errs| anyhow::anyhow!("invalid starter scenario: {errs:?}"))?;

    let llm_proxy = non_empty_secret(cli.https_proxy.as_ref());
    let telegram_proxy =
        non_empty_secret(cli.telegram_proxy.as_ref()).or_else(|| llm_proxy.clone());

    let (usage_tx, usage_rx) = mpsc::channel::<LlmUsageRecord>(1024);
    let usage_handle = spawn_usage_aggregator(storage.clone(), usage_rx);
    let storage_for_close = storage.clone();

    let raw_llm = OpenAiCompatibleProvider::new(OpenAiConfig {
        base_url: cli.llm_base_url,
        api_key: llm_api_key,
        allow_private_urls: cli.llm_allow_private_urls,
        timeout_secs: 120,
        proxy_url: llm_proxy,
    })?;
    let llm: Arc<dyn LlmProvider> = Arc::new(InstrumentedLlmProvider {
        inner: raw_llm,
        metrics: metrics.clone(),
        usage_tx,
    });

    let normalized_dm_effort = cli
        .llm_reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let builder_effort = cli
        .llm_reasoning_effort_builder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| normalized_dm_effort.as_ref().map(|_| "low".to_owned()));
    let mut coordinator = TurnCoordinator::new(storage, llm, cli.llm_model_dm.clone(), scenario)
        .with_dm_reasoning_effort(normalized_dm_effort)
        .with_builder_reasoning_effort(builder_effort);
    if let Some(router_model) = cli
        .llm_model_router
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        coordinator = coordinator.with_router_model(router_model.to_owned());
    }
    if let Some(builder_model) = cli
        .llm_model_builder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        coordinator = coordinator.with_builder_model(builder_model.to_owned());
    }
    let coordinator = Arc::new(coordinator);

    let mut tg_client_builder = teloxide::net::default_reqwest_settings()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15));
    if let Some(proxy_url) = telegram_proxy.as_deref() {
        info!("Configuring outbound HTTP proxy for Telegram client");
        tg_client_builder = tg_client_builder
            .proxy(reqwest::Proxy::all(proxy_url)?.no_proxy(reqwest::NoProxy::from_env()));
    } else {
        tg_client_builder = tg_client_builder.no_proxy();
    }
    let bot = build_styled_bot(bot_token, tg_client_builder.build()?, metrics.clone());
    let ctx = Arc::new(
        BotContext::new(coordinator, metrics)
            .with_donate_url(cli.donate_url)
            .with_admin_alert_target(cli.admin_alert_chat_id, cli.admin_alert_thread_id),
    );

    info!("Starting Telegram long polling + deadline sweeper");
    // `run_polling` owns `ctx` (which holds the last `usage_tx` via `coordinator`/`llm`),
    // so once it finishes draining in-flight turns, `usage_rx` closes naturally.
    run_polling(bot, ctx, cancel.clone()).await;

    let _ = tokio::time::timeout(Duration::from_secs(10), usage_handle).await;
    cancel.cancel();
    let _ = tokio::time::timeout(Duration::from_secs(5), obs_handle).await;
    if let Err(err) = storage_for_close.close().await {
        warn!(error = %err, "storage close / WAL checkpoint failed");
    }
    info!("Ironscribe shut down cleanly");
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if cli.healthcheck {
        if run_local_healthcheck(cli.metrics_bind) {
            std::process::exit(0);
        }
        std::process::exit(1);
    }

    let version = env!("CARGO_PKG_VERSION").to_owned();
    // Initialize Sentry and OTel synchronously BEFORE starting the Tokio runtime.
    let telemetry_guard = init_telemetry(&TelemetryConfig {
        log_format: cli.log_format.clone(),
        otel_endpoint: cli.otel_endpoint.clone(),
        service_name: cli.otel_service_name.clone(),
        environment: cli.deployment_environment.clone(),
        sentry_dsn: non_empty_secret(cli.sentry_dsn.as_ref()),
        version: version.clone(),
        db_backend: cli.database_backend.clone(),
        log_pii: cli.log_pii,
        pii_pseudonym_key: non_empty_secret(cli.pii_pseudonym_key.as_ref()),
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = rt.block_on(run_app(cli, version));
    rt.shutdown_timeout(Duration::from_secs(5));
    telemetry_guard.shutdown();
    result
}
