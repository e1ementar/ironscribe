//! Storage layer for Ironscribe: interchangeable SQLite and PostgreSQL backends
//! behind one async [`Storage`] trait.

#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "sqlite")]
pub mod sqlite;

use std::sync::Arc;

use async_trait::async_trait;
use dnd_domain::event::{GameEvent, RecordedEvent, TurnSnapshot};
use dnd_domain::memory::EpisodeSummary;
use dnd_domain::model::{Campaign, CampaignId, CharacterSheet, UserId};
use dnd_domain::window::{ActionWindow, WindowKind, WindowStatus};
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, StorageError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiCallback {
    pub token: String,
    pub campaign_id: CampaignId,
    pub user_id: UserId,
    pub action_kind: String,
    pub payload: serde_json::Value,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoreHit {
    pub id: i64,
    pub campaign_id: CampaignId,
    pub title: String,
    pub body: String,
    pub is_secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotChatRecord {
    pub chat_id: i64,
    pub chat_type: String,
    pub title: Option<String>,
    pub status: String,
    pub added_at_ms: u64,
    pub last_activity_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_at_ms: Option<u64>,
    pub turns_count: i64,
    pub rolls_count: i64,
    pub commands_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CampaignStatRow {
    pub id: String,
    pub chat_id: i64,
    pub chat_title: Option<String>,
    pub name: String,
    pub turn: u32,
    pub members_count: usize,
    pub ruleset: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusinessStats {
    pub total_chats: i64,
    pub active_chats: i64,
    pub left_chats: i64,
    pub chats_active_24h: i64,
    pub chats_active_7d: i64,
    pub chats_zero_turns: i64,
    pub total_campaigns: i64,
    pub open_windows: i64,
    pub outbox_pending: i64,
    pub total_characters: i64,
    pub total_events: i64,
    pub total_turns: i64,
    pub total_resolved_turns: i64,
    pub total_rolls: i64,
    pub chats_truncated: bool,
    pub chats: Vec<BotChatRecord>,
    pub recent_campaigns: Vec<CampaignStatRow>,
}

/// Daily per-chat LLM usage counter for cost & quota calibration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmUsageRecord {
    pub chat_id: i64,
    pub day_utc: String,
    pub model: String,
    pub stage: String,
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cached_tokens: i64,
    pub reasoning_tokens: i64,
    pub est_cost_micros: i64,
}

/// Per-chat service settings (message cleanup TTL and release changelog announcements).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSettings {
    /// Auto-delete TTL in seconds for service messages (`0` disables auto-cleanup).
    pub auto_cleanup_secs: u64,
    /// Whether this chat receives automatic release announcements on bot upgrade.
    pub changelog_enabled: bool,
    /// Last release version announced to this chat, if any.
    pub last_announced_version: Option<String>,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            auto_cleanup_secs: 300,
            changelog_enabled: true,
            last_announced_version: None,
        }
    }
}

/// An outgoing message queued for delivery to a chat (outbox row).
///
/// `id` is the window-scoped dedup key: enqueueing the same id twice is a
/// no-op. Rows are retried by the outbox sweeper until `mark_delivery_succeeded`
/// removes them; `mark_delivery_failed` bumps `attempts` and reschedules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingDelivery {
    pub id: String,
    pub campaign_id: CampaignId,
    pub chat_id: i64,
    pub thread_id: Option<i32>,
    pub payload_json: serde_json::Value,
    pub attempts: u32,
    pub next_attempt_at_ms: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),

    #[error("migration error: {0}")]
    Migrate(#[from] sqlx::migrate::MigrateError),

    #[error("stored JSON decode error: {0}")]
    Decode(#[from] serde_json::Error),

    #[error(
        "campaign {campaign_id}: optimistic lock conflict (stored v{stored}, attempted v{attempted})"
    )]
    VersionConflict {
        campaign_id: String,
        stored: i64,
        attempted: i64,
    },

    #[error("campaign {0} not found")]
    CampaignNotFound(String),

    #[error("tenant isolation violation: entity {entity_id} belongs to another campaign")]
    TenantMismatch { entity_id: String },

    #[error("campaign {0} already has an open window")]
    WindowAlreadyOpen(String),

    #[error("the current oneshot changed; check the current party before trying again")]
    OneshotChanged,

    #[error("value {0} out of range for storage")]
    OutOfRange(i128),

    #[error("unsupported storage backend: {0}")]
    UnsupportedBackend(String),
}

#[async_trait]
pub trait Storage: Send + Sync {
    async fn migrate(&self) -> Result<()>;
    async fn upsert_campaign(&self, campaign: &Campaign) -> Result<Campaign>;
    /// Persist the whole startup before making the new campaign visible.
    async fn create_oneshot(
        &self,
        campaign: &Campaign,
        hero: &CharacterSheet,
        window: &ActionWindow,
        scenario: &dnd_domain::scenario::ScenarioGraph,
        previous: Option<&Campaign>,
        replaced: Option<&ActionWindow>,
    ) -> Result<()>;
    async fn get_campaign(&self, id: &CampaignId) -> Result<Option<Campaign>>;
    async fn get_campaign_by_chat(&self, chat_id: i64) -> Result<Option<Campaign>>;
    async fn migrate_chat_id(&self, id: &CampaignId, new_chat_id: i64) -> Result<()>;
    async fn upsert_character(&self, sheet: &CharacterSheet) -> Result<()>;
    async fn list_characters(&self, campaign_id: &CampaignId) -> Result<Vec<CharacterSheet>>;
    async fn append_event(&self, event: &GameEvent, at_ms: u64) -> Result<u64>;
    async fn list_events(
        &self,
        campaign_id: &CampaignId,
        after_seq: u64,
        limit: i64,
    ) -> Result<Vec<RecordedEvent>>;
    async fn save_snapshot(&self, snapshot: &TurnSnapshot) -> Result<()>;
    async fn pop_latest_snapshot(&self, campaign_id: &CampaignId) -> Result<Option<TurnSnapshot>>;
    async fn add_lore(
        &self,
        campaign_id: &CampaignId,
        title: &str,
        body: &str,
        is_secret: bool,
    ) -> Result<i64>;
    async fn search_lore(
        &self,
        campaign_id: &CampaignId,
        query: &str,
        include_secret: bool,
    ) -> Result<Vec<LoreHit>>;
    async fn upsert_window(&self, window: &ActionWindow) -> Result<ActionWindow>;
    async fn get_open_window(&self, campaign_id: &CampaignId) -> Result<Option<ActionWindow>>;
    async fn get_last_closed_window(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<ActionWindow>>;
    /// Scene of the active window, or the latest completed window if play has stopped.
    async fn get_current_scene_id(&self, campaign_id: &CampaignId) -> Result<Option<String>>;
    async fn list_expired_open_windows(&self, now_ms: u64) -> Result<Vec<ActionWindow>>;
    async fn close_open_windows_for_campaign(&self, campaign_id: &CampaignId) -> Result<u64>;
    async fn save_episode_summary(&self, summary: &EpisodeSummary) -> Result<()>;
    async fn get_latest_episode_summary(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<EpisodeSummary>>;
    async fn put_ui_callback(&self, cb: &UiCallback) -> Result<()>;
    async fn get_ui_callback(&self, token: &str, now_ms: u64) -> Result<Option<UiCallback>>;
    async fn consume_oneshot_confirmation(
        &self,
        token: &str,
        user: UserId,
        now_ms: u64,
    ) -> Result<bool>;
    async fn prune_expired_callbacks(&self, now_ms: u64) -> Result<u64>;
    async fn ping(&self) -> Result<()>;
    async fn upsert_bot_chat(
        &self,
        chat_id: i64,
        chat_type: &str,
        title: Option<&str>,
        status: &str,
        now_ms: u64,
    ) -> Result<()>;
    async fn increment_chat_activity(
        &self,
        chat_id: i64,
        turns_delta: i64,
        rolls_delta: i64,
        commands_delta: i64,
        now_ms: u64,
    ) -> Result<()>;
    async fn get_business_stats(&self, now_ms: u64) -> Result<BusinessStats>;
    async fn get_chat_settings(&self, chat_id: i64) -> Result<ChatSettings>;
    async fn set_chat_cleanup_secs(&self, chat_id: i64, secs: u64) -> Result<()>;
    async fn set_chat_changelog_enabled(&self, chat_id: i64, enabled: bool) -> Result<()>;
    async fn set_campaign_thread_id(&self, id: &CampaignId, thread_id: Option<i32>) -> Result<()>;
    async fn set_chat_changelog_thread(&self, chat_id: i64, thread_id: Option<i32>) -> Result<()>;
    async fn list_chats_needing_changelog(
        &self,
        current_version: &str,
    ) -> Result<Vec<(i64, Option<i32>)>>;
    async fn mark_chat_left(&self, chat_id: i64) -> Result<()>;
    async fn mark_chat_changelog_announced(&self, chat_id: i64, version: &str) -> Result<()>;
    async fn enqueue_pending_delivery(&self, delivery: &PendingDelivery) -> Result<()>;
    async fn list_due_deliveries(
        &self,
        now_ms: u64,
        max_attempts: u32,
        limit: i64,
    ) -> Result<Vec<PendingDelivery>>;
    async fn mark_delivery_succeeded(&self, id: &str) -> Result<()>;
    async fn mark_delivery_failed(&self, id: &str, next_attempt_at_ms: u64) -> Result<()>;
    async fn save_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
        scenario: &dnd_domain::scenario::ScenarioGraph,
    ) -> Result<()>;
    async fn get_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<dnd_domain::scenario::ScenarioGraph>>;
    async fn list_recent_chat_scenarios(
        &self,
        chat_id: i64,
        limit: i64,
    ) -> Result<Vec<dnd_domain::scenario::ScenarioGraph>>;
    async fn record_llm_usage(&self, rec: &LlmUsageRecord) -> Result<()>;
}

pub async fn connect(backend: &str, database_url: &str) -> Result<Arc<dyn Storage>> {
    match backend {
        #[cfg(feature = "sqlite")]
        "sqlite" => Ok(Arc::new(sqlite::SqliteStorage::new(database_url).await?)),
        #[cfg(feature = "postgres")]
        "postgres" | "postgresql" => Ok(Arc::new(
            postgres::PostgresStorage::new(database_url).await?,
        )),
        other => Err(StorageError::UnsupportedBackend(other.to_owned())),
    }
}

pub(crate) fn to_u64(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| StorageError::OutOfRange(i128::from(value)))
}

pub(crate) fn to_i64(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| StorageError::OutOfRange(i128::from(value)))
}

pub(crate) fn to_i32(value: u32) -> Result<i32> {
    i32::try_from(value).map_err(|_| StorageError::OutOfRange(i128::from(value)))
}

pub(crate) const fn window_kind_str(kind: WindowKind) -> &'static str {
    match kind {
        WindowKind::Action => "action",
        WindowKind::Vote => "vote",
    }
}

pub(crate) const fn window_status_str(status: WindowStatus) -> &'static str {
    match status {
        WindowStatus::Open => "open",
        WindowStatus::Closing => "closing",
        WindowStatus::Closed => "closed",
    }
}

pub(crate) fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => {
            db.code().as_deref() == Some("23505")
                || db.message().to_ascii_lowercase().contains("unique")
        }
        _ => false,
    }
}

pub(crate) fn window_write_error(err: sqlx::Error, campaign_id: &CampaignId) -> StorageError {
    if is_unique_violation(&err) {
        StorageError::WindowAlreadyOpen(campaign_id.0.clone())
    } else {
        StorageError::Database(err)
    }
}
