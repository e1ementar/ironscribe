//! SQLite backend: WAL mode, foreign keys on, FTS5 full-text search over lore.

use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use dnd_domain::event::{GameEvent, RecordedEvent, TurnSnapshot};
use dnd_domain::memory::EpisodeSummary;
use dnd_domain::model::{Campaign, CampaignId, CharacterId, CharacterSheet, TurnNumber, UserId};
use dnd_domain::window::{ActionWindow, WindowStatus};
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions};

use crate::{
    LoreHit, PendingDelivery, Result, Storage, StorageError, UiCallback, to_i32, to_i64, to_u64,
    window_kind_str, window_status_str, window_write_error,
};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations/sqlite");

pub struct SqliteStorage {
    pool: SqlitePool,
}

impl SqliteStorage {
    pub async fn new(database_url: &str) -> Result<Self> {
        let path = database_url
            .strip_prefix("sqlite://")
            .or_else(|| database_url.strip_prefix("sqlite:"))
            .unwrap_or(database_url);
        let path = path.split('?').next().unwrap_or(path);

        let options = SqliteConnectOptions::new()
            .filename(path)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true)
            .busy_timeout(Duration::from_secs(5))
            .create_if_missing(true);

        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        Ok(Self { pool })
    }
}

#[derive(sqlx::FromRow)]
struct CampaignRow {
    id: String,
    telegram_chat_id: i64,
    telegram_thread_id: Option<i32>,
    name: String,
    settings_json: String,
    owner_id: i64,
    members_json: String,
    turn: i64,
    version: i64,
    initiative_json: String,
    active_character: Option<String>,
}

impl CampaignRow {
    fn into_model(self) -> Result<Campaign> {
        Ok(Campaign {
            id: CampaignId(self.id),
            telegram_chat_id: self.telegram_chat_id,
            telegram_thread_id: self.telegram_thread_id,
            name: self.name,
            settings: serde_json::from_str(&self.settings_json)?,
            owner: UserId(self.owner_id),
            members: serde_json::from_str(&self.members_json)?,
            turn: TurnNumber(
                u32::try_from(self.turn)
                    .map_err(|_| StorageError::OutOfRange(i128::from(self.turn)))?,
            ),
            version: self.version,
            initiative_order: serde_json::from_str(&self.initiative_json)?,
            active_character: self.active_character.map(CharacterId),
        })
    }
}

#[derive(sqlx::FromRow)]
struct VersionRow {
    version: i64,
}

#[derive(sqlx::FromRow)]
struct SheetRow {
    sheet_json: String,
}

#[derive(sqlx::FromRow)]
struct SeqRow {
    seq: i64,
}

#[derive(sqlx::FromRow)]
struct EventRow {
    seq: i64,
    at_ms: i64,
    event_json: String,
}

#[derive(sqlx::FromRow)]
struct SnapshotRow {
    snapshot_json: String,
}

#[derive(sqlx::FromRow)]
struct IdRow {
    id: i64,
}

#[derive(sqlx::FromRow)]
struct LoreRow {
    id: i64,
    campaign_id: String,
    title: String,
    body: String,
    is_secret: bool,
}

impl LoreRow {
    fn into_hit(self) -> LoreHit {
        LoreHit {
            id: self.id,
            campaign_id: CampaignId(self.campaign_id),
            title: self.title,
            body: self.body,
            is_secret: self.is_secret,
        }
    }
}

#[derive(sqlx::FromRow)]
struct UiCallbackRow {
    token: String,
    campaign_id: String,
    user_id: i64,
    action_kind: String,
    payload_json: String,
    expires_at_ms: i64,
}

impl UiCallbackRow {
    fn into_domain(self) -> Result<UiCallback> {
        Ok(UiCallback {
            token: self.token,
            campaign_id: CampaignId(self.campaign_id),
            user_id: UserId(self.user_id),
            action_kind: self.action_kind,
            payload: serde_json::from_str(&self.payload_json)?,
            expires_at_ms: to_u64(self.expires_at_ms)?,
        })
    }
}

#[derive(sqlx::FromRow)]
struct PendingDeliveryRow {
    id: String,
    campaign_id: String,
    chat_id: i64,
    thread_id: Option<i32>,
    payload_json: String,
    attempts: i64,
    next_attempt_at_ms: i64,
}

impl PendingDeliveryRow {
    fn into_domain(self) -> Result<PendingDelivery> {
        Ok(PendingDelivery {
            id: self.id,
            campaign_id: CampaignId(self.campaign_id),
            chat_id: self.chat_id,
            thread_id: self.thread_id,
            payload_json: serde_json::from_str(&self.payload_json)?,
            attempts: u32::try_from(self.attempts)
                .map_err(|_| StorageError::OutOfRange(i128::from(self.attempts)))?,
            next_attempt_at_ms: to_u64(self.next_attempt_at_ms)?,
        })
    }
}

fn fts_match_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|token| format!("\"{}\"", token.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

#[async_trait]
impl Storage for SqliteStorage {
    async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    async fn upsert_campaign(&self, campaign: &Campaign) -> Result<Campaign> {
        let id = campaign.id.0.clone();
        let settings_json = serde_json::to_string(&campaign.settings)?;
        let members_json = serde_json::to_string(&campaign.members)?;
        let initiative_json = serde_json::to_string(&campaign.initiative_order)?;
        let active = campaign.active_character.as_ref().map(|c| c.0.clone());

        let stored_version: Option<i64> =
            sqlx::query_as::<_, VersionRow>("SELECT version FROM campaigns WHERE id = ?1")
                .bind(&id)
                .fetch_optional(&self.pool)
                .await?
                .map(|row| row.version);

        let updated;
        if let Some(stored) = stored_version {
            if stored != campaign.version {
                return Err(StorageError::VersionConflict {
                    campaign_id: id,
                    stored,
                    attempted: campaign.version,
                });
            }
            let new_version = campaign.version + 1;
            let result = sqlx::query(
                "UPDATE campaigns
                    SET telegram_chat_id = ?2,
                        telegram_thread_id = COALESCE(?3, telegram_thread_id),
                        name = ?4,
                        settings_json = ?5,
                        owner_id = ?6,
                        members_json = ?7,
                        turn = ?8,
                        version = ?9,
                        initiative_json = ?10,
                        active_character = ?11,
                        updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                  WHERE id = ?1 AND version = ?12",
            )
            .bind(&id)
            .bind(campaign.telegram_chat_id)
            .bind(campaign.telegram_thread_id)
            .bind(&campaign.name)
            .bind(settings_json)
            .bind(campaign.owner.0)
            .bind(members_json)
            .bind(i64::from(campaign.turn.0))
            .bind(new_version)
            .bind(initiative_json)
            .bind(active)
            .bind(campaign.version)
            .execute(&self.pool)
            .await?;
            if result.rows_affected() == 0 {
                return Err(StorageError::VersionConflict {
                    campaign_id: id,
                    stored: campaign.version,
                    attempted: campaign.version,
                });
            }
            updated = true;
        } else {
            let result = sqlx::query(
                "INSERT INTO campaigns
                    (id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id, members_json,
                     turn, version, initiative_json, active_character, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(&id)
            .bind(campaign.telegram_chat_id)
            .bind(campaign.telegram_thread_id)
            .bind(&campaign.name)
            .bind(settings_json)
            .bind(campaign.owner.0)
            .bind(members_json)
            .bind(i64::from(campaign.turn.0))
            .bind(campaign.version)
            .bind(initiative_json)
            .bind(active)
            .execute(&self.pool)
            .await?;
            if result.rows_affected() == 0 {
                return Err(StorageError::VersionConflict {
                    campaign_id: id,
                    stored: campaign.version,
                    attempted: campaign.version,
                });
            }
            updated = false;
        }

        let mut campaign = campaign.clone();
        if updated {
            campaign.version += 1;
        }
        Ok(campaign)
    }

    #[allow(clippy::too_many_lines)]
    async fn create_oneshot(
        &self,
        campaign: &Campaign,
        hero: &CharacterSheet,
        window: &ActionWindow,
        scenario: &dnd_domain::scenario::ScenarioGraph,
        previous: Option<&Campaign>,
        replaced: Option<&ActionWindow>,
    ) -> Result<()> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let current: Option<(String, i64)> = sqlx::query_as(
            "SELECT id, version FROM campaigns WHERE telegram_chat_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(campaign.telegram_chat_id)
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_ref().map(|(id, v)| (id.as_str(), *v))
            != previous.map(|p| (p.id.0.as_str(), p.version))
        {
            return Err(StorageError::OneshotChanged);
        }

        if let Some(old) = replaced {
            let mut closed = old.clone();
            closed.status = WindowStatus::Closed;
            closed.version += 1;
            let result = sqlx::query(
                "UPDATE action_windows SET status = 'closed', window_json = ?1,
                     version = ?2, updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = ?3 AND campaign_id = ?4
                   AND status = 'open' AND version = ?5",
            )
            .bind(serde_json::to_string(&closed)?)
            .bind(closed.version)
            .bind(&old.id.0)
            .bind(&old.campaign_id.0)
            .bind(old.version)
            .execute(&mut *tx)
            .await?;
            if result.rows_affected() != 1 {
                return Err(StorageError::OneshotChanged);
            }
        } else if let Some(previous) = previous {
            let active: Option<String> = sqlx::query_scalar(
                "SELECT id FROM action_windows WHERE campaign_id = ?1
                 AND status IN ('open', 'closing') LIMIT 1",
            )
            .bind(&previous.id.0)
            .fetch_optional(&mut *tx)
            .await?;
            if active.is_some() {
                return Err(StorageError::OneshotChanged);
            }
        }

        sqlx::query(
            "INSERT INTO campaigns
                (id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id,
                 members_json, turn, version, initiative_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        )
        .bind(&campaign.id.0)
        .bind(campaign.telegram_chat_id)
        .bind(campaign.telegram_thread_id)
        .bind(&campaign.name)
        .bind(serde_json::to_string(&campaign.settings)?)
        .bind(campaign.owner.0)
        .bind(serde_json::to_string(&campaign.members)?)
        .bind(i64::from(campaign.turn.0))
        .bind(campaign.version)
        .bind(serde_json::to_string(&campaign.initiative_order)?)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO characters (id, campaign_id, owner_id, sheet_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        )
        .bind(&hero.id.0)
        .bind(&hero.campaign_id.0)
        .bind(hero.owner.0)
        .bind(serde_json::to_string(hero)?)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO action_windows (id, campaign_id, scene_id, kind, status, deadline_ms, version, window_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'open', ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))",
        )
        .bind(&window.id.0)
        .bind(&window.campaign_id.0)
        .bind(&window.scene_id)
        .bind(window_kind_str(window.kind))
        .bind(to_i64(window.deadline_ms)?)
        .bind(window.version)
        .bind(serde_json::to_string(window)?)
        .execute(&mut *tx)
        .await?;
        let event = GameEvent::TurnStarted {
            campaign_id: campaign.id.clone(),
            turn: campaign.turn,
            actor: hero.id.clone(),
        };
        sqlx::query("INSERT INTO game_events (campaign_id, at_ms, event_json) VALUES (?1, ?2, ?3)")
            .bind(&campaign.id.0)
            .bind(to_i64(window.opens_at_ms)?)
            .bind(serde_json::to_string(&event)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO campaign_scenarios (campaign_id, scenario_id, version, scenario_json, created_at)
             VALUES (?1, ?2, ?3, ?4, datetime('now'))
             ON CONFLICT(campaign_id) DO UPDATE SET
                scenario_id = excluded.scenario_id,
                version = excluded.version,
                scenario_json = excluded.scenario_json",
        )
        .bind(&campaign.id.0)
        .bind(&scenario.id)
        .bind(i64::from(scenario.version))
        .bind(serde_json::to_string(scenario)?)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_campaign(&self, id: &CampaignId) -> Result<Option<Campaign>> {
        let row = sqlx::query_as::<_, CampaignRow>(
            "SELECT id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id, members_json,
                    turn, version, initiative_json, active_character
               FROM campaigns
              WHERE id = ?1",
        )
        .bind(id.0.clone())
        .fetch_optional(&self.pool)
        .await?;
        row.map(CampaignRow::into_model).transpose()
    }

    async fn get_campaign_by_chat(&self, chat_id: i64) -> Result<Option<Campaign>> {
        let row = sqlx::query_as::<_, CampaignRow>(
            "SELECT id, telegram_chat_id, telegram_thread_id, name, settings_json, owner_id, members_json,
                    turn, version, initiative_json, active_character
               FROM campaigns
              WHERE telegram_chat_id = ?1
              ORDER BY created_at DESC, rowid DESC
              LIMIT 1",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(CampaignRow::into_model).transpose()
    }

    async fn migrate_chat_id(&self, id: &CampaignId, new_chat_id: i64) -> Result<()> {
        let result = sqlx::query(
            "UPDATE campaigns
                SET telegram_chat_id = ?2,
                    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
              WHERE id = ?1",
        )
        .bind(id.0.clone())
        .bind(new_chat_id)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::CampaignNotFound(id.0.clone()));
        }
        Ok(())
    }

    async fn upsert_character(&self, sheet: &CharacterSheet) -> Result<()> {
        let result = sqlx::query(
            "INSERT INTO characters (id, campaign_id, owner_id, sheet_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             ON CONFLICT (id) DO UPDATE SET
                owner_id = excluded.owner_id,
                sheet_json = excluded.sheet_json,
                updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE characters.campaign_id = excluded.campaign_id",
        )
        .bind(sheet.id.0.clone())
        .bind(sheet.campaign_id.0.clone())
        .bind(sheet.owner.0)
        .bind(serde_json::to_string(sheet)?)
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Err(StorageError::TenantMismatch {
                entity_id: sheet.id.0.clone(),
            });
        }
        Ok(())
    }

    async fn list_characters(&self, campaign_id: &CampaignId) -> Result<Vec<CharacterSheet>> {
        let rows = sqlx::query_as::<_, SheetRow>(
            "SELECT sheet_json FROM characters WHERE campaign_id = ?1 ORDER BY updated_at, id",
        )
        .bind(campaign_id.0.clone())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| Ok(serde_json::from_str(&row.sheet_json)?))
            .collect()
    }

    async fn append_event(&self, event: &GameEvent, at_ms: u64) -> Result<u64> {
        let row = sqlx::query_as::<_, SeqRow>(
            "INSERT INTO game_events (campaign_id, at_ms, event_json)
             VALUES (?1, ?2, ?3)
             RETURNING seq",
        )
        .bind(event.campaign_id().0.clone())
        .bind(to_i64(at_ms)?)
        .bind(serde_json::to_string(event)?)
        .fetch_one(&self.pool)
        .await?;
        to_u64(row.seq)
    }

    async fn list_events(
        &self,
        campaign_id: &CampaignId,
        after_seq: u64,
        limit: i64,
    ) -> Result<Vec<RecordedEvent>> {
        let rows = sqlx::query_as::<_, EventRow>(
            "SELECT seq, at_ms, event_json
               FROM game_events
              WHERE campaign_id = ?1 AND seq > ?2
              ORDER BY seq
              LIMIT ?3",
        )
        .bind(campaign_id.0.clone())
        .bind(to_i64(after_seq)?)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(RecordedEvent {
                    seq: to_u64(row.seq)?,
                    at_ms: to_u64(row.at_ms)?,
                    event: serde_json::from_str(&row.event_json)?,
                })
            })
            .collect()
    }

    async fn save_snapshot(&self, snapshot: &TurnSnapshot) -> Result<()> {
        sqlx::query(
            "INSERT INTO turn_snapshots (campaign_id, turn, taken_at_ms, snapshot_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (campaign_id, turn) DO UPDATE SET
                taken_at_ms = excluded.taken_at_ms,
                snapshot_json = excluded.snapshot_json",
        )
        .bind(snapshot.campaign_id.0.clone())
        .bind(i64::from(snapshot.turn.0))
        .bind(to_i64(snapshot.taken_at_ms)?)
        .bind(serde_json::to_string(snapshot)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn pop_latest_snapshot(&self, campaign_id: &CampaignId) -> Result<Option<TurnSnapshot>> {
        let row = sqlx::query_as::<_, SnapshotRow>(
            "DELETE FROM turn_snapshots
              WHERE campaign_id = ?1
                AND turn = (SELECT MAX(turn) FROM turn_snapshots WHERE campaign_id = ?1)
              RETURNING snapshot_json",
        )
        .bind(campaign_id.0.clone())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| Ok(serde_json::from_str(&row.snapshot_json)?))
            .transpose()
    }

    async fn add_lore(
        &self,
        campaign_id: &CampaignId,
        title: &str,
        body: &str,
        is_secret: bool,
    ) -> Result<i64> {
        let row = sqlx::query_as::<_, IdRow>(
            "INSERT INTO lore_entries (campaign_id, title, body, is_secret)
             VALUES (?1, ?2, ?3, ?4)
             RETURNING id",
        )
        .bind(campaign_id.0.clone())
        .bind(title)
        .bind(body)
        .bind(is_secret)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.id)
    }

    async fn search_lore(
        &self,
        campaign_id: &CampaignId,
        query: &str,
        include_secret: bool,
    ) -> Result<Vec<LoreHit>> {
        let cid = campaign_id.0.clone();
        let trimmed = query.trim();
        let secret_flag = i64::from(include_secret);

        if trimmed.is_empty() {
            let pattern = format!("%{trimmed}%");
            let rows = sqlx::query_as::<_, LoreRow>(
                "SELECT l.id, l.campaign_id, l.title, l.body, l.is_secret
                   FROM lore_entries l
                  WHERE l.campaign_id = ?1
                    AND (l.title LIKE ?2 OR l.body LIKE ?2)
                    AND (?3 = 1 OR l.is_secret = 0)
                  ORDER BY l.id
                  LIMIT 50",
            )
            .bind(&cid)
            .bind(pattern)
            .bind(secret_flag)
            .fetch_all(&self.pool)
            .await?;
            return Ok(rows.into_iter().map(LoreRow::into_hit).collect());
        }

        let rows = sqlx::query_as::<_, LoreRow>(
            "SELECT l.id, l.campaign_id, l.title, l.body, l.is_secret
               FROM lore_entries l
               JOIN lore_fts ON lore_fts.rowid = l.id
              WHERE lore_fts MATCH ?1
                AND l.campaign_id = ?2
                AND (?3 = 1 OR l.is_secret = 0)
              ORDER BY rank
              LIMIT 50",
        )
        .bind(fts_match_query(trimmed))
        .bind(&cid)
        .bind(secret_flag)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(LoreRow::into_hit).collect())
    }

    async fn upsert_window(&self, window: &ActionWindow) -> Result<ActionWindow> {
        let deadline_ms = to_i64(window.deadline_ms)?;
        let updated_at = Utc::now().to_rfc3339();
        let kind = window_kind_str(window.kind);
        let status = window_status_str(window.status);
        let campaign_id = window.campaign_id.clone();

        let mut tx = self.pool.begin().await?;

        let stored: Option<i64> =
            sqlx::query_scalar::<_, i64>("SELECT version FROM action_windows WHERE id = ?1")
                .bind(&window.id.0)
                .fetch_optional(&mut *tx)
                .await?;

        let mut out = window.clone();
        match stored {
            None => {
                let json = serde_json::to_string(&out)?;
                sqlx::query(
                    "INSERT INTO action_windows
                        (id, campaign_id, scene_id, kind, status, deadline_ms, version, window_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .bind(&out.id.0)
                .bind(&campaign_id.0)
                .bind(&out.scene_id)
                .bind(kind)
                .bind(status)
                .bind(deadline_ms)
                .bind(out.version)
                .bind(&json)
                .bind(&updated_at)
                .execute(&mut *tx)
                .await
                .map_err(|e| window_write_error(e, &campaign_id))?;
            }
            Some(v) if v != window.version => {
                return Err(StorageError::VersionConflict {
                    campaign_id: campaign_id.0,
                    stored: v,
                    attempted: window.version,
                });
            }
            Some(v) => {
                out.version = v + 1;
                let json = serde_json::to_string(&out)?;
                let res = sqlx::query(
                    "UPDATE action_windows
                        SET scene_id = ?2, kind = ?3, status = ?4, deadline_ms = ?5,
                            window_json = ?6, updated_at = ?7, version = ?8
                      WHERE id = ?1 AND version = ?9",
                )
                .bind(&out.id.0)
                .bind(&out.scene_id)
                .bind(kind)
                .bind(status)
                .bind(deadline_ms)
                .bind(&json)
                .bind(&updated_at)
                .bind(out.version)
                .bind(v)
                .execute(&mut *tx)
                .await
                .map_err(|e| window_write_error(e, &campaign_id))?;
                if res.rows_affected() == 0 {
                    return Err(StorageError::VersionConflict {
                        campaign_id: campaign_id.0,
                        stored: v,
                        attempted: window.version,
                    });
                }
            }
        }
        tx.commit().await?;
        Ok(out)
    }

    async fn get_open_window(&self, campaign_id: &CampaignId) -> Result<Option<ActionWindow>> {
        let json: Option<String> = sqlx::query_scalar::<_, String>(
            "SELECT window_json FROM action_windows
              WHERE campaign_id = ?1 AND status IN ('open', 'closing')
              ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    async fn get_last_closed_window(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<ActionWindow>> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT window_json FROM action_windows WHERE campaign_id = ?1 AND status = 'closed'
             ORDER BY json_extract(window_json, '$.opens_at_ms') DESC, updated_at DESC, id DESC
             LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|json| Ok(serde_json::from_str(&json)?)).transpose()
    }

    async fn get_current_scene_id(&self, campaign_id: &CampaignId) -> Result<Option<String>> {
        let scene_id = sqlx::query_scalar(
            "SELECT scene_id FROM action_windows WHERE campaign_id = ?1
              ORDER BY CASE WHEN status IN ('open', 'closing') THEN 0 ELSE 1 END,
                       json_extract(window_json, '$.opens_at_ms') DESC,
                       updated_at DESC, id DESC
              LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(scene_id)
    }

    async fn list_expired_open_windows(&self, now_ms: u64) -> Result<Vec<ActionWindow>> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT w.window_json
               FROM action_windows w
               JOIN campaigns c ON c.id = w.campaign_id
               LEFT JOIN bot_chats bc ON bc.chat_id = c.telegram_chat_id
              WHERE (w.status = 'open' OR w.status = 'closing')
                AND w.deadline_ms <= ?1
                AND COALESCE(bc.status, 'active') = 'active'
              ORDER BY w.deadline_ms",
        )
        .bind(to_i64(now_ms)?)
        .fetch_all(&self.pool)
        .await?;
        rows.iter().map(|j| Ok(serde_json::from_str(j)?)).collect()
    }

    async fn close_open_windows_for_campaign(&self, campaign_id: &CampaignId) -> Result<u64> {
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE action_windows
                SET status = 'closed',
                    window_json = json_set(window_json, '$.status', 'closed', '$.version', version + 1),
                    version = version + 1,
                    updated_at = ?2
              WHERE campaign_id = ?1
                AND status IN ('open', 'closing')",
        )
        .bind(&campaign_id.0)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    async fn save_episode_summary(&self, summary: &EpisodeSummary) -> Result<()> {
        sqlx::query(
            "INSERT INTO episode_summaries
                (id, campaign_id, episode_number, summary_json, approved, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (campaign_id, episode_number) DO UPDATE SET
                id = excluded.id,
                summary_json = excluded.summary_json,
                approved = excluded.approved,
                updated_at = excluded.updated_at",
        )
        .bind(&summary.id)
        .bind(&summary.campaign_id.0)
        .bind(to_i32(summary.episode_number)?)
        .bind(serde_json::to_string(summary)?)
        .bind(i32::from(summary.approved))
        .bind(Utc::now().to_rfc3339())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_latest_episode_summary(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<EpisodeSummary>> {
        let json: Option<String> = sqlx::query_scalar::<_, String>(
            "SELECT summary_json FROM episode_summaries
              WHERE campaign_id = ?1
              ORDER BY episode_number DESC LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
    }

    async fn put_ui_callback(&self, cb: &UiCallback) -> Result<()> {
        sqlx::query(
            "INSERT INTO ui_callbacks (token, campaign_id, user_id, action_kind, payload_json, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (token) DO UPDATE SET
                campaign_id = excluded.campaign_id,
                user_id = excluded.user_id,
                action_kind = excluded.action_kind,
                payload_json = excluded.payload_json,
                expires_at_ms = excluded.expires_at_ms",
        )
        .bind(&cb.token)
        .bind(&cb.campaign_id.0)
        .bind(cb.user_id.0)
        .bind(&cb.action_kind)
        .bind(serde_json::to_string(&cb.payload)?)
        .bind(to_i64(cb.expires_at_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_ui_callback(&self, token: &str, now_ms: u64) -> Result<Option<UiCallback>> {
        sqlx::query_as::<_, UiCallbackRow>(
            "SELECT token, campaign_id, user_id, action_kind, payload_json, expires_at_ms
               FROM ui_callbacks
              WHERE token = ?1 AND expires_at_ms > ?2",
        )
        .bind(token)
        .bind(to_i64(now_ms)?)
        .fetch_optional(&self.pool)
        .await?
        .map(UiCallbackRow::into_domain)
        .transpose()
    }

    async fn consume_oneshot_confirmation(
        &self,
        token: &str,
        user: UserId,
        now_ms: u64,
    ) -> Result<bool> {
        let result = sqlx::query(
            "DELETE FROM ui_callbacks WHERE token = ?1 AND user_id = ?2
             AND expires_at_ms > ?3 AND action_kind = 'replace_oneshot'",
        )
        .bind(token)
        .bind(user.0)
        .bind(to_i64(now_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn prune_expired_callbacks(&self, now_ms: u64) -> Result<u64> {
        let res = sqlx::query("DELETE FROM ui_callbacks WHERE expires_at_ms <= ?1")
            .bind(to_i64(now_ms)?)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    async fn ping(&self) -> Result<()> {
        let _: (i64,) = sqlx::query_as("SELECT 1").fetch_one(&self.pool).await?;
        Ok(())
    }

    async fn upsert_bot_chat(
        &self,
        chat_id: i64,
        chat_type: &str,
        title: Option<&str>,
        status: &str,
        now_ms: u64,
    ) -> Result<()> {
        let now = to_i64(now_ms)?;
        let left_at = (status != "active").then_some(now);
        sqlx::query(
            "INSERT INTO bot_chats (chat_id, chat_type, title, status, added_at_ms, last_activity_ms, left_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)
             ON CONFLICT(chat_id) DO UPDATE SET
               chat_type = excluded.chat_type,
               title = COALESCE(excluded.title, bot_chats.title),
               status = excluded.status,
               last_activity_ms = CASE WHEN excluded.status = 'active' THEN excluded.last_activity_ms ELSE bot_chats.last_activity_ms END,
               left_at_ms = CASE WHEN excluded.status = 'active' THEN NULL ELSE COALESCE(excluded.left_at_ms, bot_chats.left_at_ms) END",
        )
        .bind(chat_id)
        .bind(chat_type)
        .bind(title)
        .bind(status)
        .bind(now)
        .bind(left_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn increment_chat_activity(
        &self,
        chat_id: i64,
        turns_delta: i64,
        rolls_delta: i64,
        commands_delta: i64,
        now_ms: u64,
    ) -> Result<()> {
        let now = to_i64(now_ms)?;
        sqlx::query(
            "UPDATE bot_chats
                SET turns_count = turns_count + ?2,
                    rolls_count = rolls_count + ?3,
                    commands_count = commands_count + ?4,
                    last_activity_ms = ?5
              WHERE chat_id = ?1",
        )
        .bind(chat_id)
        .bind(turns_delta)
        .bind(rolls_delta)
        .bind(commands_delta)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    async fn get_business_stats(&self, now_ms: u64) -> Result<crate::BusinessStats> {
        #[derive(sqlx::FromRow)]
        struct ChatAggRow {
            total_chats: i64,
            active_chats: i64,
            left_chats: i64,
            chats_active_24h: i64,
            chats_active_7d: i64,
            chats_zero_turns: i64,
            total_turns: i64,
            total_rolls: i64,
        }
        #[derive(sqlx::FromRow)]
        struct ChatRow {
            chat_id: i64,
            chat_type: String,
            title: Option<String>,
            status: String,
            added_at_ms: i64,
            last_activity_ms: i64,
            left_at_ms: Option<i64>,
            turns_count: i64,
            rolls_count: i64,
            commands_count: i64,
        }
        #[derive(sqlx::FromRow)]
        struct CampRow {
            id: String,
            telegram_chat_id: i64,
            name: String,
            settings_json: String,
            members_json: String,
            turn: i64,
            updated_at: String,
            chat_title: Option<String>,
        }

        let day_ms: u64 = 86_400_000;
        let cutoff_24h = to_i64(now_ms.saturating_sub(day_ms))?;
        let cutoff_7d = to_i64(now_ms.saturating_sub(7 * day_ms))?;

        let agg = sqlx::query_as::<_, ChatAggRow>(
            "SELECT COUNT(*) AS total_chats,
                    COALESCE(SUM(CASE WHEN status = 'active' THEN 1 ELSE 0 END), 0) AS active_chats,
                    COALESCE(SUM(CASE WHEN status != 'active' THEN 1 ELSE 0 END), 0) AS left_chats,
                    COALESCE(SUM(CASE WHEN status = 'active' AND last_activity_ms >= ?1 THEN 1 ELSE 0 END), 0) AS chats_active_24h,
                    COALESCE(SUM(CASE WHEN status = 'active' AND last_activity_ms >= ?2 THEN 1 ELSE 0 END), 0) AS chats_active_7d,
                    COALESCE(SUM(CASE WHEN status = 'active' AND turns_count = 0 THEN 1 ELSE 0 END), 0) AS chats_zero_turns,
                    COALESCE(SUM(turns_count), 0) AS total_turns,
                    COALESCE(SUM(rolls_count), 0) AS total_rolls
               FROM bot_chats",
        )
        .bind(cutoff_24h)
        .bind(cutoff_7d)
        .fetch_one(&self.pool)
        .await?;

        let mut stats = crate::BusinessStats {
            total_chats: agg.total_chats,
            active_chats: agg.active_chats,
            left_chats: agg.left_chats,
            chats_active_24h: agg.chats_active_24h,
            chats_active_7d: agg.chats_active_7d,
            chats_zero_turns: agg.chats_zero_turns,
            total_turns: agg.total_turns,
            total_rolls: agg.total_rolls,
            chats_truncated: agg.total_chats > 200,
            ..Default::default()
        };

        let rows = sqlx::query_as::<_, ChatRow>(
            "SELECT chat_id, chat_type, title, status, added_at_ms, last_activity_ms,
                    left_at_ms, turns_count, rolls_count, commands_count
               FROM bot_chats
              ORDER BY last_activity_ms DESC
              LIMIT 200",
        )
        .fetch_all(&self.pool)
        .await?;

        for r in rows {
            stats.chats.push(crate::BotChatRecord {
                chat_id: r.chat_id,
                chat_type: r.chat_type,
                title: r.title,
                status: r.status,
                added_at_ms: u64::try_from(r.added_at_ms).unwrap_or(0),
                last_activity_ms: u64::try_from(r.last_activity_ms).unwrap_or(0),
                left_at_ms: r.left_at_ms.and_then(|v| u64::try_from(v).ok()),
                turns_count: r.turns_count,
                rolls_count: r.rolls_count,
                commands_count: r.commands_count,
            });
        }

        stats.total_campaigns = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM campaigns")
            .fetch_one(&self.pool)
            .await?;
        stats.total_resolved_turns =
            sqlx::query_scalar::<_, i64>("SELECT COALESCE(SUM(turn), 0) FROM campaigns")
                .fetch_one(&self.pool)
                .await?;
        stats.open_windows = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM action_windows WHERE status = 'open'",
        )
        .fetch_one(&self.pool)
        .await?;
        stats.outbox_pending =
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pending_deliveries")
                .fetch_one(&self.pool)
                .await?;
        stats.total_characters = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM characters")
            .fetch_one(&self.pool)
            .await?;
        stats.total_events = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM game_events")
            .fetch_one(&self.pool)
            .await?;

        let camp_rows = sqlx::query_as::<_, CampRow>(
            "SELECT c.id, c.telegram_chat_id, c.name, c.settings_json, c.members_json,
                    c.turn, c.updated_at, b.title AS chat_title
               FROM campaigns c
               LEFT JOIN bot_chats b ON b.chat_id = c.telegram_chat_id
              ORDER BY c.updated_at DESC
              LIMIT 50",
        )
        .fetch_all(&self.pool)
        .await?;
        for cr in camp_rows {
            let members_count = serde_json::from_str::<
                std::collections::BTreeMap<String, serde_json::Value>,
            >(&cr.members_json)
            .map_or(0, |m| m.len());
            let ruleset =
                serde_json::from_str::<dnd_domain::model::CampaignSettings>(&cr.settings_json)
                    .map_or_else(|_| "Unknown".to_owned(), |s| format!("{:?}", s.ruleset));
            stats.recent_campaigns.push(crate::CampaignStatRow {
                id: cr.id,
                chat_id: cr.telegram_chat_id,
                chat_title: cr.chat_title,
                name: cr.name,
                turn: u32::try_from(cr.turn).unwrap_or(0),
                members_count,
                ruleset,
                updated_at: cr.updated_at,
            });
        }
        Ok(stats)
    }

    async fn get_chat_settings(&self, chat_id: i64) -> Result<crate::ChatSettings> {
        #[derive(sqlx::FromRow)]
        struct SettingsRow {
            auto_cleanup_secs: i64,
            changelog_enabled: i64,
            last_announced_version: Option<String>,
        }
        let row = sqlx::query_as::<_, SettingsRow>(
            "SELECT auto_cleanup_secs, changelog_enabled, last_announced_version
               FROM bot_chats
              WHERE chat_id = ?1",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some(r) => crate::ChatSettings {
                auto_cleanup_secs: u64::try_from(r.auto_cleanup_secs).unwrap_or(300),
                changelog_enabled: r.changelog_enabled != 0,
                last_announced_version: r.last_announced_version,
            },
            None => crate::ChatSettings::default(),
        })
    }

    async fn set_chat_cleanup_secs(&self, chat_id: i64, secs: u64) -> Result<()> {
        let secs_i64 = to_i64(secs)?;
        let now = to_i64(u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0))?;
        sqlx::query(
            "INSERT INTO bot_chats (chat_id, chat_type, status, added_at_ms, last_activity_ms, auto_cleanup_secs)
             VALUES (?1, 'group', 'active', ?2, ?2, ?3)
             ON CONFLICT(chat_id) DO UPDATE SET auto_cleanup_secs = excluded.auto_cleanup_secs",
        )
        .bind(chat_id)
        .bind(now)
        .bind(secs_i64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_chat_changelog_enabled(&self, chat_id: i64, enabled: bool) -> Result<()> {
        let flag: i64 = i64::from(enabled);
        let now = to_i64(u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0))?;
        sqlx::query(
            "INSERT INTO bot_chats (chat_id, chat_type, status, added_at_ms, last_activity_ms, changelog_enabled)
             VALUES (?1, 'group', 'active', ?2, ?2, ?3)
             ON CONFLICT(chat_id) DO UPDATE SET changelog_enabled = excluded.changelog_enabled",
        )
        .bind(chat_id)
        .bind(now)
        .bind(flag)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_campaign_thread_id(&self, id: &CampaignId, thread_id: Option<i32>) -> Result<()> {
        sqlx::query("UPDATE campaigns SET telegram_thread_id = ?1 WHERE id = ?2")
            .bind(thread_id)
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_chat_changelog_thread(&self, chat_id: i64, thread_id: Option<i32>) -> Result<()> {
        sqlx::query("UPDATE bot_chats SET changelog_thread_id = ?1 WHERE chat_id = ?2")
            .bind(thread_id)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn list_chats_needing_changelog(
        &self,
        current_version: &str,
    ) -> Result<Vec<(i64, Option<i32>)>> {
        let rows: Vec<(i64, Option<i32>)> = sqlx::query_as(
            "SELECT b.chat_id,
                    COALESCE(
                        b.changelog_thread_id,
                        (SELECT c.telegram_thread_id
                           FROM campaigns c
                          WHERE c.telegram_chat_id = b.chat_id
                          ORDER BY c.updated_at DESC
                          LIMIT 1)
                    )
               FROM bot_chats b
              WHERE b.status = 'active'
                AND b.chat_type IN ('group', 'supergroup')
                AND b.changelog_enabled = 1
                AND (b.last_announced_version IS NULL OR b.last_announced_version != ?1)
              ORDER BY b.last_activity_ms DESC",
        )
        .bind(current_version)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    async fn mark_chat_left(&self, chat_id: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let now_ms = Utc::now().timestamp_millis();
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE bot_chats SET status = 'left', left_at_ms = ?2 WHERE chat_id = ?1")
            .bind(chat_id)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE action_windows
                SET status = 'closed',
                    window_json = json_set(window_json, '$.status', 'closed', '$.version', version + 1),
                    version = version + 1,
                    updated_at = ?2
              WHERE status IN ('open', 'closing')
                AND campaign_id IN (SELECT id FROM campaigns WHERE telegram_chat_id = ?1)",
        )
        .bind(chat_id)
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM pending_deliveries WHERE chat_id = ?1")
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn mark_chat_changelog_announced(&self, chat_id: i64, version: &str) -> Result<()> {
        sqlx::query(
            "UPDATE bot_chats
                SET last_announced_version = ?2
              WHERE chat_id = ?1",
        )
        .bind(chat_id)
        .bind(version)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn enqueue_pending_delivery(&self, delivery: &PendingDelivery) -> Result<()> {
        sqlx::query(
            "INSERT INTO pending_deliveries
                (id, campaign_id, chat_id, thread_id, payload_json, attempts, next_attempt_at_ms, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&delivery.id)
        .bind(&delivery.campaign_id.0)
        .bind(delivery.chat_id)
        .bind(delivery.thread_id)
        .bind(serde_json::to_string(&delivery.payload_json)?)
        .bind(i64::from(delivery.attempts))
        .bind(to_i64(delivery.next_attempt_at_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn list_due_deliveries(
        &self,
        now_ms: u64,
        max_attempts: u32,
        limit: i64,
    ) -> Result<Vec<PendingDelivery>> {
        let rows = sqlx::query_as::<_, PendingDeliveryRow>(
            "SELECT id, campaign_id, chat_id, thread_id, payload_json, attempts, next_attempt_at_ms
               FROM pending_deliveries
              WHERE next_attempt_at_ms <= ?1 AND attempts < ?2
              ORDER BY next_attempt_at_ms ASC
              LIMIT ?3",
        )
        .bind(to_i64(now_ms)?)
        .bind(i64::from(max_attempts))
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(PendingDeliveryRow::into_domain)
            .collect()
    }

    async fn mark_delivery_succeeded(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM pending_deliveries WHERE id = ?1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn mark_delivery_failed(&self, id: &str, next_attempt_at_ms: u64) -> Result<()> {
        sqlx::query(
            "UPDATE pending_deliveries
                SET attempts = attempts + 1, next_attempt_at_ms = ?2
              WHERE id = ?1",
        )
        .bind(id)
        .bind(to_i64(next_attempt_at_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn save_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
        scenario: &dnd_domain::scenario::ScenarioGraph,
    ) -> Result<()> {
        let json = serde_json::to_string(scenario)?;
        sqlx::query(
            "INSERT INTO campaign_scenarios (campaign_id, scenario_id, version, scenario_json, created_at)
             VALUES (?1, ?2, ?3, ?4, datetime('now'))
             ON CONFLICT(campaign_id) DO UPDATE SET
                scenario_id = excluded.scenario_id,
                version = excluded.version,
                scenario_json = excluded.scenario_json",
        )
        .bind(&campaign_id.0)
        .bind(&scenario.id)
        .bind(i64::from(scenario.version))
        .bind(json)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_campaign_scenario(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<dnd_domain::scenario::ScenarioGraph>> {
        let row: Option<(String,)> =
            sqlx::query_as("SELECT scenario_json FROM campaign_scenarios WHERE campaign_id = ?1")
                .bind(&campaign_id.0)
                .fetch_optional(&self.pool)
                .await?;
        match row {
            Some((json,)) => Ok(Some(serde_json::from_str(&json)?)),
            None => Ok(None),
        }
    }

    async fn list_recent_chat_scenarios(
        &self,
        chat_id: i64,
        limit: i64,
    ) -> Result<Vec<dnd_domain::scenario::ScenarioGraph>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT cs.scenario_json
               FROM campaigns c
               JOIN campaign_scenarios cs ON cs.campaign_id = c.id
              WHERE c.telegram_chat_id = ?1
              ORDER BY c.created_at DESC, c.id DESC
              LIMIT ?2",
        )
        .bind(chat_id)
        .bind(limit.max(0))
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(json,)| Ok(serde_json::from_str(&json)?))
            .collect()
    }

    async fn record_llm_usage(&self, rec: &crate::LlmUsageRecord) -> Result<()> {
        sqlx::query(
            "INSERT INTO llm_usage_daily
                (chat_id, day_utc, model, stage, calls, input_tokens, output_tokens,
                 cached_tokens, reasoning_tokens, est_cost_micros)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (chat_id, day_utc, model, stage) DO UPDATE SET
                calls = llm_usage_daily.calls + excluded.calls,
                input_tokens = llm_usage_daily.input_tokens + excluded.input_tokens,
                output_tokens = llm_usage_daily.output_tokens + excluded.output_tokens,
                cached_tokens = llm_usage_daily.cached_tokens + excluded.cached_tokens,
                reasoning_tokens = llm_usage_daily.reasoning_tokens + excluded.reasoning_tokens,
                est_cost_micros = llm_usage_daily.est_cost_micros + excluded.est_cost_micros",
        )
        .bind(rec.chat_id)
        .bind(&rec.day_utc)
        .bind(&rec.model)
        .bind(&rec.stage)
        .bind(rec.calls)
        .bind(rec.input_tokens)
        .bind(rec.output_tokens)
        .bind(rec.cached_tokens)
        .bind(rec.reasoning_tokens)
        .bind(rec.est_cost_micros)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use dnd_domain::model::{
        CampaignRole, CampaignSettings, CombatMode, Locale, RulesetKind, TurnTriggerMode,
    };

    fn campaign_fixture(id: &str, chat_id: i64) -> Campaign {
        Campaign {
            id: CampaignId(id.to_owned()),
            telegram_chat_id: chat_id,
            telegram_thread_id: None,
            name: "Пещера драконов".to_owned(),
            settings: CampaignSettings {
                ruleset: RulesetKind::Srd2014,
                combat_mode: CombatMode::TheaterOfTheMind,
                turn_trigger: TurnTriggerMode::Explicit,
                locale: Locale::Ru,
                show_en_terms_hint: true,
            },
            owner: UserId(42),
            members: BTreeMap::from([
                (UserId(42), CampaignRole::Owner),
                (UserId(7), CampaignRole::Player),
            ]),
            turn: TurnNumber(1),
            version: 1,
            initiative_order: vec![CharacterId("char-hero".to_owned())],
            active_character: Some(CharacterId("char-hero".to_owned())),
        }
    }

    fn character_fixture(campaign: &CampaignId, id: &str, owner: i64) -> CharacterSheet {
        CharacterSheet::new(
            CharacterId(id.to_owned()),
            campaign.clone(),
            UserId(owner),
            "Торин",
            22,
            16,
        )
    }

    async fn memory_storage() -> SqliteStorage {
        let storage = SqliteStorage::new("sqlite::memory:")
            .await
            .expect("connect");
        storage.migrate().await.expect("migrate");
        storage
    }

    #[tokio::test]
    async fn campaign_crud_optimistic_lock_and_chat_migration() {
        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-1", -1001);

        let saved = storage.upsert_campaign(&campaign).await.unwrap();
        assert_eq!(saved.version, 1);

        let read = storage
            .get_campaign(&campaign.id)
            .await
            .unwrap()
            .expect("campaign");
        assert_eq!(read.name, campaign.name);
        assert_eq!(read.telegram_chat_id, -1001);

        let mut update = read.clone();
        update.name = "Новая пещера".to_owned();
        update.turn = update.turn.increment();
        let saved = storage.upsert_campaign(&update).await.unwrap();
        assert_eq!(saved.version, 2);

        let stale = read.clone();
        let err = storage.upsert_campaign(&stale).await.unwrap_err();
        assert!(matches!(
            err,
            StorageError::VersionConflict {
                stored: 2,
                attempted: 1,
                ..
            }
        ));

        storage.migrate_chat_id(&campaign.id, -2002).await.unwrap();
        assert!(storage.get_campaign_by_chat(-2002).await.unwrap().is_some());
        assert!(
            storage
                .get_campaign_by_chat(campaign.telegram_chat_id)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn multiple_campaigns_per_chat_newest_wins_history_preserved() {
        let storage = memory_storage().await;
        let chat_id = -5005_i64;

        let first = campaign_fixture("camp-chat-1", chat_id);
        storage.upsert_campaign(&first).await.unwrap();

        let hero = character_fixture(&first.id, "char-old-hero", 42);
        storage.upsert_character(&hero).await.unwrap();
        storage
            .append_event(
                &GameEvent::SceneChanged {
                    campaign_id: first.id.clone(),
                    scene: "Пещера".to_owned(),
                },
                1_000,
            )
            .await
            .unwrap();

        let second = Campaign {
            id: CampaignId("camp-chat-2".to_owned()),
            name: "Второй ваншот".to_owned(),
            ..campaign_fixture("camp-chat-2", chat_id)
        };
        storage.upsert_campaign(&second).await.unwrap();

        let latest = storage
            .get_campaign_by_chat(chat_id)
            .await
            .unwrap()
            .expect("campaign for chat");
        assert_eq!(latest.id, second.id);
        assert!(storage.get_campaign(&first.id).await.unwrap().is_some());

        assert_eq!(storage.list_characters(&first.id).await.unwrap().len(), 1);
        assert_eq!(
            storage.list_events(&first.id, 0, 10).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn characters_events_and_turn_snapshots() {
        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-2", 2002);
        storage.upsert_campaign(&campaign).await.unwrap();

        let hero = character_fixture(&campaign.id, "char-hero", 42);
        let rogue = character_fixture(&campaign.id, "char-rogue", 7);

        storage.upsert_character(&hero).await.unwrap();
        storage.upsert_character(&rogue).await.unwrap();

        let mut hero_upd = hero.clone();
        hero_upd.hp_current = 5;
        storage.upsert_character(&hero_upd).await.unwrap();

        // Cross-tenant character hijack must be rejected.
        let other_camp = campaign_fixture("camp-other", 9999);
        storage.upsert_campaign(&other_camp).await.unwrap();
        let mut hijack = hero_upd.clone();
        hijack.campaign_id = other_camp.id.clone();
        assert!(matches!(
            storage.upsert_character(&hijack).await.unwrap_err(),
            StorageError::TenantMismatch { .. }
        ));

        let characters = storage.list_characters(&campaign.id).await.unwrap();
        assert_eq!(characters.len(), 2);

        let scene = GameEvent::SceneChanged {
            campaign_id: campaign.id.clone(),
            scene: "Пещера".to_owned(),
        };
        let seq1 = storage.append_event(&scene, 1_000).await.unwrap();
        assert_eq!(seq1, 1);

        let snap1 = TurnSnapshot {
            campaign_id: campaign.id.clone(),
            turn: TurnNumber(1),
            taken_at_ms: 1_500,
            characters: BTreeMap::from([(CharacterId("char-hero".to_owned()), hero_upd)]),
        };
        storage.save_snapshot(&snap1).await.unwrap();
        let popped = storage
            .pop_latest_snapshot(&campaign.id)
            .await
            .unwrap()
            .expect("snap1");
        assert_eq!(popped.turn, TurnNumber(1));
        assert!(
            storage
                .pop_latest_snapshot(&campaign.id)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn lore_fts_search_respects_secret_flag() {
        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-lore", 3003);
        storage.upsert_campaign(&campaign).await.unwrap();
        let cid = campaign.id.clone();

        storage
            .add_lore(
                &cid,
                "Драконы пещер",
                "Древний красный дракон охраняет золотую пещеру.",
                false,
            )
            .await
            .unwrap();
        storage
            .add_lore(
                &cid,
                "Тропический дракон",
                "Зеленый дракон живет в джунглях и дышит ядом.",
                false,
            )
            .await
            .unwrap();
        storage
            .add_lore(
                &cid,
                "Дракон-тезка",
                "Секретный дракон: это засада мастера.",
                true,
            )
            .await
            .unwrap();

        let public_hits = storage.search_lore(&cid, "дракон", false).await.unwrap();
        assert_eq!(public_hits.len(), 2);
        assert!(public_hits.iter().all(|hit| !hit.is_secret));

        let all_hits = storage.search_lore(&cid, "дракон", true).await.unwrap();
        assert_eq!(all_hits.len(), 3);
        assert!(all_hits.iter().any(|hit| hit.is_secret));

        let body_only = storage.search_lore(&cid, "джунглях", true).await.unwrap();
        assert_eq!(body_only.len(), 1);
        assert_eq!(body_only[0].title, "Тропический дракон");
    }

    #[tokio::test]
    async fn restart_confirmation_requires_the_issuer_and_is_single_use() {
        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-restart", 4005);
        storage.upsert_campaign(&campaign).await.unwrap();
        let callback = UiCallback {
            token: "restart-test".into(),
            campaign_id: campaign.id,
            user_id: UserId(42),
            action_kind: "replace_oneshot".into(),
            payload: serde_json::json!({}),
            expires_at_ms: 2_000,
        };
        storage.put_ui_callback(&callback).await.unwrap();
        assert!(
            !storage
                .consume_oneshot_confirmation(&callback.token, UserId(7), 1_000)
                .await
                .unwrap()
        );
        assert!(
            !storage
                .consume_oneshot_confirmation(&callback.token, callback.user_id, 2_000)
                .await
                .unwrap()
        );
        assert!(
            storage
                .consume_oneshot_confirmation(&callback.token, callback.user_id, 1_000)
                .await
                .unwrap()
        );
        assert!(
            !storage
                .consume_oneshot_confirmation(&callback.token, callback.user_id, 1_001)
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn current_scene_survives_reopening_the_database() {
        use dnd_domain::window::{WindowId, WindowKind, WindowStatus};

        let path = std::env::temp_dir().join(format!("ironscribe-{}.db", uuid::Uuid::new_v4()));
        let path = path.to_str().unwrap();
        let mut storage = SqliteStorage::new(path).await.unwrap();
        storage.migrate().await.unwrap();

        let campaign = campaign_fixture("camp-map", 4100);
        storage.upsert_campaign(&campaign).await.unwrap();
        assert_eq!(
            storage.get_current_scene_id(&campaign.id).await.unwrap(),
            None,
        );

        for (index, scene_id) in ["tavern", "west-arch", "ambush", "negotiation", "finale"]
            .into_iter()
            .enumerate()
        {
            let opens_at_ms = index as u64 * 1_000;
            let mut window = storage
                .upsert_window(&ActionWindow {
                    id: WindowId(format!("map-{index}")),
                    campaign_id: campaign.id.clone(),
                    scene_id: scene_id.to_owned(),
                    kind: WindowKind::Action,
                    status: WindowStatus::Open,
                    opens_at_ms,
                    deadline_ms: opens_at_ms + 1_000,
                    version: 1,
                    scoreboard_message_id: None,
                    slots: BTreeMap::new(),
                    vote: None,
                })
                .await
                .unwrap();

            storage.pool.close().await;
            storage = SqliteStorage::new(path).await.unwrap();
            assert_eq!(
                storage
                    .get_current_scene_id(&campaign.id)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(scene_id),
            );
            window.status = WindowStatus::Closed;
            storage.upsert_window(&window).await.unwrap();
        }

        storage.pool.close().await;
        storage = SqliteStorage::new(path).await.unwrap();
        assert_eq!(
            storage
                .get_current_scene_id(&campaign.id)
                .await
                .unwrap()
                .as_deref(),
            Some("finale"),
        );
        assert!(
            storage
                .get_open_window(&campaign.id)
                .await
                .unwrap()
                .is_none()
        );
        storage.pool.close().await;
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn windows_episode_summaries_and_ui_callbacks() {
        use dnd_domain::memory::{EpistemicEntry, EpistemicStatus};
        use dnd_domain::window::{PlayerSlotState, WindowId, WindowKind, WindowStatus};

        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-win", 4004);
        storage.upsert_campaign(&campaign).await.unwrap();

        let w1 = ActionWindow {
            id: WindowId("w-1".into()),
            campaign_id: campaign.id.clone(),
            scene_id: "tavern".into(),
            kind: WindowKind::Action,
            status: WindowStatus::Open,
            opens_at_ms: 1_000,
            deadline_ms: 5_000,
            version: 1,
            scoreboard_message_id: None,
            slots: BTreeMap::from([(UserId(42), PlayerSlotState::Pending)]),
            vote: None,
        };
        let saved = storage.upsert_window(&w1).await.unwrap();
        assert_eq!(saved.version, 1);

        // Second open window for same campaign must fail with WindowAlreadyOpen.
        let mut w2 = w1.clone();
        w2.id = WindowId("w-2".into());
        assert!(matches!(
            storage.upsert_window(&w2).await.unwrap_err(),
            StorageError::WindowAlreadyOpen(_)
        ));

        // Sweeper finds expired open window.
        assert_eq!(
            storage
                .list_expired_open_windows(4_999)
                .await
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            storage
                .list_expired_open_windows(5_000)
                .await
                .unwrap()
                .len(),
            1
        );

        // Close w1 with optimistic lock bump, then open w2 succeeds.
        let mut closing = storage
            .get_open_window(&campaign.id)
            .await
            .unwrap()
            .unwrap();
        closing.status = WindowStatus::Closed;
        let closed = storage.upsert_window(&closing).await.unwrap();
        assert_eq!(closed.version, 2);
        assert!(
            storage
                .get_open_window(&campaign.id)
                .await
                .unwrap()
                .is_none()
        );
        storage.upsert_window(&w2).await.unwrap();

        // Episode summary upsert & fetch.
        let mut summary = EpisodeSummary::new("ep-1", campaign.id.clone(), 1);
        summary.entries.push(EpistemicEntry::new(
            "f-1",
            campaign.id.clone(),
            EpistemicStatus::ObservedFact,
            "Герои вошли в таверну",
            TurnNumber(1),
        ));
        storage.save_episode_summary(&summary).await.unwrap();
        let loaded = storage
            .get_latest_episode_summary(&campaign.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(loaded.entries.len(), 1);

        // UI callback TTL & prune.
        let cb = UiCallback {
            token: "tok-abc".into(),
            campaign_id: campaign.id.clone(),
            user_id: UserId(42),
            action_kind: "roll_now".into(),
            payload: serde_json::json!({"window_id": "w-2"}),
            expires_at_ms: 10_000,
        };
        storage.put_ui_callback(&cb).await.unwrap();
        assert!(
            storage
                .get_ui_callback("tok-abc", 9_999)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            storage
                .get_ui_callback("tok-abc", 10_000)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(storage.prune_expired_callbacks(10_000).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn bot_chats_registry_and_business_stats() {
        let storage = memory_storage().await;
        storage.ping().await.unwrap();

        let now_ms = 10_000_000_000_u64;
        storage
            .upsert_bot_chat(-1001, "supergroup", Some("Tavern Crew"), "active", now_ms)
            .await
            .unwrap();
        storage
            .upsert_bot_chat(
                -1002,
                "group",
                Some("Old Party"),
                "left",
                now_ms - 10 * 86_400_000,
            )
            .await
            .unwrap();
        storage
            .increment_chat_activity(-1001, 2, 5, 3, now_ms)
            .await
            .unwrap();

        let campaign = campaign_fixture("camp-stats", -1001);
        let saved = storage.upsert_campaign(&campaign).await.unwrap();
        storage
            .set_campaign_thread_id(&saved.id, Some(42))
            .await
            .unwrap();
        // Subsequent campaign upsert with `None` thread_id must preserve stored `Some(42)`.
        let mut stale = saved.clone();
        stale.name = "Updated Tavern".to_owned();
        storage.upsert_campaign(&stale).await.unwrap();

        let stats = storage.get_business_stats(now_ms).await.unwrap();
        assert_eq!(stats.total_chats, 2);
        assert_eq!(stats.active_chats, 1);
        assert_eq!(stats.left_chats, 1);
        assert_eq!(stats.chats_active_24h, 1);
        assert_eq!(stats.chats_active_7d, 1);
        assert_eq!(stats.total_campaigns, 1);
        assert_eq!(stats.total_turns, 2);
        assert_eq!(stats.total_rolls, 5);
        assert_eq!(stats.recent_campaigns.len(), 1);
        assert_eq!(
            stats.recent_campaigns[0].chat_title.as_deref(),
            Some("Tavern Crew")
        );

        let def_settings = storage.get_chat_settings(-1001).await.unwrap();
        assert_eq!(def_settings.auto_cleanup_secs, 300);
        assert!(def_settings.changelog_enabled);
        assert_eq!(def_settings.last_announced_version, None);

        let needing = storage.list_chats_needing_changelog("0.3.0").await.unwrap();
        assert_eq!(needing, vec![(-1001, Some(42))]);

        storage
            .mark_chat_changelog_announced(-1001, "0.3.0")
            .await
            .unwrap();
        assert_eq!(
            storage.list_chats_needing_changelog("0.3.0").await.unwrap(),
            Vec::<(i64, Option<i32>)>::new()
        );

        storage.set_chat_cleanup_secs(-1001, 120).await.unwrap();
        storage
            .set_chat_changelog_enabled(-1001, false)
            .await
            .unwrap();
        let updated = storage.get_chat_settings(-1001).await.unwrap();
        assert_eq!(updated.auto_cleanup_secs, 120);
        assert!(!updated.changelog_enabled);
        assert_eq!(updated.last_announced_version.as_deref(), Some("0.3.0"));
    }

    #[tokio::test]
    async fn pending_deliveries_enqueue_retry_and_ack() {
        let storage = memory_storage().await;
        let campaign = campaign_fixture("camp-outbox", 6006);
        storage.upsert_campaign(&campaign).await.unwrap();

        let first = PendingDelivery {
            id: "win-42:msg-1".to_owned(),
            campaign_id: campaign.id.clone(),
            chat_id: 6006,
            thread_id: Some(77),
            payload_json: serde_json::json!({"text": "первое сообщение"}),
            attempts: 0,
            next_attempt_at_ms: 1_000,
        };
        let second = PendingDelivery {
            id: "win-42:msg-2".to_owned(),
            campaign_id: campaign.id.clone(),
            chat_id: 6006,
            thread_id: None,
            payload_json: serde_json::json!({"text": "второе сообщение"}),
            attempts: 0,
            next_attempt_at_ms: 500,
        };

        // Idempotent enqueue: repeating the same id keeps exactly one row.
        storage.enqueue_pending_delivery(&first).await.unwrap();
        storage.enqueue_pending_delivery(&first).await.unwrap();
        storage.enqueue_pending_delivery(&second).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pending_deliveries")
            .fetch_one(&storage.pool)
            .await
            .unwrap();
        assert_eq!(count, 2);

        // Nothing is due before the earliest deadline.
        assert_eq!(
            storage.list_due_deliveries(499, 5, 10).await.unwrap().len(),
            0
        );

        // Due rows come back ordered by next_attempt_at_ms; limit is honored.
        let due = storage.list_due_deliveries(1_000, 5, 10).await.unwrap();
        assert_eq!(due, vec![second.clone(), first.clone()]);
        assert_eq!(
            storage.list_due_deliveries(1_000, 5, 1).await.unwrap(),
            vec![second.clone()]
        );

        // Failure bumps attempts and reschedules the delivery.
        storage
            .mark_delivery_failed("win-42:msg-1", 2_500)
            .await
            .unwrap();
        assert_eq!(
            storage.list_due_deliveries(2_499, 5, 10).await.unwrap(),
            vec![second]
        );
        let due = storage.list_due_deliveries(2_500, 5, 10).await.unwrap();
        assert_eq!(due.len(), 2);
        assert_eq!(due[1].id, "win-42:msg-1");
        assert_eq!(due[1].attempts, 1);
        assert_eq!(due[1].next_attempt_at_ms, 2_500);

        // max_attempts cutoff filters the exhausted row out.
        let due = storage.list_due_deliveries(2_500, 1, 10).await.unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].id, "win-42:msg-2");

        // Success ack removes the row for good (second ack is a no-op).
        storage
            .mark_delivery_succeeded("win-42:msg-1")
            .await
            .unwrap();
        storage
            .mark_delivery_succeeded("win-42:msg-1")
            .await
            .unwrap();
        let remaining = storage.list_due_deliveries(5_000, 5, 10).await.unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "win-42:msg-2");
    }
}
