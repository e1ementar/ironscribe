//! PostgreSQL backend: JSONB columns, TIMESTAMPTZ, BIGSERIAL keys,
//! tsvector + GIN full-text search over lore.

use std::collections::BTreeMap;

use async_trait::async_trait;
use dnd_domain::event::{GameEvent, RecordedEvent, TurnSnapshot};
use dnd_domain::memory::EpisodeSummary;
use dnd_domain::model::{
    Campaign, CampaignId, CampaignRole, CampaignSettings, CharacterId, CharacterSheet, TurnNumber,
    UserId,
};
use dnd_domain::window::{ActionWindow, WindowStatus};
use sqlx::migrate::Migrator;
use sqlx::postgres::{PgPool, PgPoolOptions};
use sqlx::types::Json;

use crate::{
    LoreHit, PendingDelivery, Result, Storage, StorageError, UiCallback, to_i32, to_i64, to_u64,
    window_kind_str, window_status_str, window_write_error,
};

static MIGRATOR: Migrator = sqlx::migrate!("./migrations/postgres");

pub struct PostgresStorage {
    pool: PgPool,
}

impl PostgresStorage {
    pub async fn new(database_url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .connect(database_url)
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
    settings_json: Json<CampaignSettings>,
    owner_id: i64,
    members_json: Json<BTreeMap<UserId, CampaignRole>>,
    turn: i32,
    version: i64,
    initiative_json: Json<Vec<CharacterId>>,
    active_character: Option<String>,
}

impl CampaignRow {
    fn into_model(self) -> Result<Campaign> {
        Ok(Campaign {
            id: CampaignId(self.id),
            telegram_chat_id: self.telegram_chat_id,
            telegram_thread_id: self.telegram_thread_id,
            name: self.name,
            settings: self.settings_json.0,
            owner: UserId(self.owner_id),
            members: self.members_json.0,
            turn: TurnNumber(
                u32::try_from(self.turn)
                    .map_err(|_| StorageError::OutOfRange(i128::from(self.turn)))?,
            ),
            version: self.version,
            initiative_order: self.initiative_json.0,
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
    sheet_json: Json<CharacterSheet>,
}

#[derive(sqlx::FromRow)]
struct SeqRow {
    seq: i64,
}

#[derive(sqlx::FromRow)]
struct EventRow {
    seq: i64,
    at_ms: i64,
    event_json: Json<GameEvent>,
}

#[derive(sqlx::FromRow)]
struct SnapshotRow {
    snapshot_json: Json<TurnSnapshot>,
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
    payload_json: Json<serde_json::Value>,
    expires_at_ms: i64,
}

impl UiCallbackRow {
    fn into_domain(self) -> Result<UiCallback> {
        Ok(UiCallback {
            token: self.token,
            campaign_id: CampaignId(self.campaign_id),
            user_id: UserId(self.user_id),
            action_kind: self.action_kind,
            payload: self.payload_json.0,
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
    payload_json: Json<serde_json::Value>,
    attempts: i32,
    next_attempt_at_ms: i64,
}

impl PendingDeliveryRow {
    fn into_domain(self) -> Result<PendingDelivery> {
        Ok(PendingDelivery {
            id: self.id,
            campaign_id: CampaignId(self.campaign_id),
            chat_id: self.chat_id,
            thread_id: self.thread_id,
            payload_json: self.payload_json.0,
            attempts: u32::try_from(self.attempts)
                .map_err(|_| StorageError::OutOfRange(i128::from(self.attempts)))?,
            next_attempt_at_ms: to_u64(self.next_attempt_at_ms)?,
        })
    }
}

#[async_trait]
impl Storage for PostgresStorage {
    async fn migrate(&self) -> Result<()> {
        MIGRATOR.run(&self.pool).await?;
        Ok(())
    }

    async fn upsert_campaign(&self, campaign: &Campaign) -> Result<Campaign> {
        let id = campaign.id.0.clone();
        let settings = Json(serde_json::to_value(&campaign.settings)?);
        let members = Json(serde_json::to_value(&campaign.members)?);
        let initiative = Json(serde_json::to_value(&campaign.initiative_order)?);
        let active = campaign.active_character.as_ref().map(|c| c.0.clone());
        let turn_i32 = to_i32(campaign.turn.0)?;

        let stored_version: Option<i64> =
            sqlx::query_as::<_, VersionRow>("SELECT version FROM campaigns WHERE id = $1")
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
                    SET telegram_chat_id = $2,
                        telegram_thread_id = COALESCE($3, telegram_thread_id),
                        name = $4,
                        settings_json = $5,
                        owner_id = $6,
                        members_json = $7,
                        turn = $8,
                        version = $9,
                        initiative_json = $10,
                        active_character = $11,
                        updated_at = now()
                  WHERE id = $1 AND version = $12",
            )
            .bind(&id)
            .bind(campaign.telegram_chat_id)
            .bind(campaign.telegram_thread_id)
            .bind(&campaign.name)
            .bind(settings)
            .bind(campaign.owner.0)
            .bind(members)
            .bind(turn_i32)
            .bind(new_version)
            .bind(initiative)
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
                     turn, version, initiative_json, active_character)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(&id)
            .bind(campaign.telegram_chat_id)
            .bind(campaign.telegram_thread_id)
            .bind(&campaign.name)
            .bind(settings)
            .bind(campaign.owner.0)
            .bind(members)
            .bind(turn_i32)
            .bind(campaign.version)
            .bind(initiative)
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
        let mut tx = self.pool.begin().await?;
        // Serialize starts for this chat, even before its first campaign exists.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(campaign.telegram_chat_id)
            .execute(&mut *tx)
            .await?;
        let current: Option<(String, i64)> = sqlx::query_as(
            "SELECT id, version FROM campaigns WHERE telegram_chat_id = $1
             ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE",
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
                "UPDATE action_windows SET status = 'closed', window_json = $1,
                     version = $2, updated_at = clock_timestamp()
                 WHERE id = $3 AND campaign_id = $4
                   AND status = 'open' AND version = $5",
            )
            .bind(Json(serde_json::to_value(&closed)?))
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
                "SELECT id FROM action_windows WHERE campaign_id = $1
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, clock_timestamp(), clock_timestamp())",
        )
        .bind(&campaign.id.0)
        .bind(campaign.telegram_chat_id)
        .bind(campaign.telegram_thread_id)
        .bind(&campaign.name)
        .bind(Json(serde_json::to_value(&campaign.settings)?))
        .bind(campaign.owner.0)
        .bind(Json(serde_json::to_value(&campaign.members)?))
        .bind(to_i32(campaign.turn.0)?)
        .bind(campaign.version)
        .bind(Json(serde_json::to_value(&campaign.initiative_order)?))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO characters (id, campaign_id, owner_id, sheet_json, updated_at)
             VALUES ($1, $2, $3, $4, clock_timestamp())",
        )
        .bind(&hero.id.0)
        .bind(&hero.campaign_id.0)
        .bind(hero.owner.0)
        .bind(Json(serde_json::to_value(hero)?))
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO action_windows (id, campaign_id, scene_id, kind, status, deadline_ms, version, window_json)
             VALUES ($1, $2, $3, $4, 'open', $5, $6, $7)",
        )
        .bind(&window.id.0)
        .bind(&window.campaign_id.0)
        .bind(&window.scene_id)
        .bind(window_kind_str(window.kind))
        .bind(to_i64(window.deadline_ms)?)
        .bind(window.version)
        .bind(Json(serde_json::to_value(window)?))
        .execute(&mut *tx)
        .await?;
        let event = GameEvent::TurnStarted {
            campaign_id: campaign.id.clone(),
            turn: campaign.turn,
            actor: hero.id.clone(),
        };
        sqlx::query("INSERT INTO game_events (campaign_id, at_ms, event_json) VALUES ($1, $2, $3)")
            .bind(&campaign.id.0)
            .bind(to_i64(window.opens_at_ms)?)
            .bind(Json(serde_json::to_value(&event)?))
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO campaign_scenarios (campaign_id, scenario_id, version, scenario_json, created_at)
             VALUES ($1, $2, $3, $4, NOW()::text)
             ON CONFLICT(campaign_id) DO UPDATE SET
                scenario_id = EXCLUDED.scenario_id,
                version = EXCLUDED.version,
                scenario_json = EXCLUDED.scenario_json",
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
              WHERE id = $1",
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
              WHERE telegram_chat_id = $1
              ORDER BY created_at DESC, id DESC
              LIMIT 1",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(CampaignRow::into_model).transpose()
    }

    async fn migrate_chat_id(&self, id: &CampaignId, new_chat_id: i64) -> Result<()> {
        let result = sqlx::query(
            "UPDATE campaigns SET telegram_chat_id = $2, updated_at = now() WHERE id = $1",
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
            "INSERT INTO characters (id, campaign_id, owner_id, sheet_json)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (id) DO UPDATE SET
                owner_id = EXCLUDED.owner_id,
                sheet_json = EXCLUDED.sheet_json,
                updated_at = now()
             WHERE characters.campaign_id = EXCLUDED.campaign_id",
        )
        .bind(sheet.id.0.clone())
        .bind(sheet.campaign_id.0.clone())
        .bind(sheet.owner.0)
        .bind(Json(serde_json::to_value(sheet)?))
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
            "SELECT sheet_json FROM characters WHERE campaign_id = $1 ORDER BY updated_at, id",
        )
        .bind(campaign_id.0.clone())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|row| row.sheet_json.0).collect())
    }

    async fn append_event(&self, event: &GameEvent, at_ms: u64) -> Result<u64> {
        let row = sqlx::query_as::<_, SeqRow>(
            "INSERT INTO game_events (campaign_id, at_ms, event_json)
             VALUES ($1, $2, $3)
             RETURNING seq",
        )
        .bind(event.campaign_id().0.clone())
        .bind(to_i64(at_ms)?)
        .bind(Json(serde_json::to_value(event)?))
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
              WHERE campaign_id = $1 AND seq > $2
              ORDER BY seq
              LIMIT $3",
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
                    event: row.event_json.0,
                })
            })
            .collect()
    }

    async fn save_snapshot(&self, snapshot: &TurnSnapshot) -> Result<()> {
        sqlx::query(
            "INSERT INTO turn_snapshots (campaign_id, turn, taken_at_ms, snapshot_json)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (campaign_id, turn) DO UPDATE SET
                taken_at_ms = EXCLUDED.taken_at_ms,
                snapshot_json = EXCLUDED.snapshot_json",
        )
        .bind(snapshot.campaign_id.0.clone())
        .bind(to_i32(snapshot.turn.0)?)
        .bind(to_i64(snapshot.taken_at_ms)?)
        .bind(Json(serde_json::to_value(snapshot)?))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn pop_latest_snapshot(&self, campaign_id: &CampaignId) -> Result<Option<TurnSnapshot>> {
        let row = sqlx::query_as::<_, SnapshotRow>(
            "DELETE FROM turn_snapshots
              WHERE campaign_id = $1
                AND turn = (SELECT MAX(turn) FROM turn_snapshots WHERE campaign_id = $1)
              RETURNING snapshot_json",
        )
        .bind(campaign_id.0.clone())
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|row| row.snapshot_json.0))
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
             VALUES ($1, $2, $3, $4)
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

        if trimmed.is_empty() {
            let pattern = format!("%{trimmed}%");
            let rows = sqlx::query_as::<_, LoreRow>(
                "SELECT l.id, l.campaign_id, l.title, l.body, l.is_secret
                   FROM lore_entries l
                  WHERE l.campaign_id = $1
                    AND (l.title ILIKE $2 OR l.body ILIKE $2)
                    AND ($3 OR NOT l.is_secret)
                  ORDER BY l.id
                  LIMIT 50",
            )
            .bind(&cid)
            .bind(pattern)
            .bind(include_secret)
            .fetch_all(&self.pool)
            .await?;
            return Ok(rows.into_iter().map(LoreRow::into_hit).collect());
        }

        let rows = sqlx::query_as::<_, LoreRow>(
            "SELECT l.id, l.campaign_id, l.title, l.body, l.is_secret
               FROM lore_entries l
              WHERE l.campaign_id = $1
                AND l.tsv @@ plainto_tsquery('simple', $2)
                AND ($3 OR NOT l.is_secret)
              ORDER BY ts_rank(l.tsv, plainto_tsquery('simple', $2)) DESC
              LIMIT 50",
        )
        .bind(&cid)
        .bind(trimmed)
        .bind(include_secret)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(LoreRow::into_hit).collect())
    }

    async fn upsert_window(&self, window: &ActionWindow) -> Result<ActionWindow> {
        let deadline_ms = to_i64(window.deadline_ms)?;
        let kind = window_kind_str(window.kind);
        let status = window_status_str(window.status);
        let campaign_id = window.campaign_id.clone();

        let mut tx = self.pool.begin().await?;

        let stored: Option<i64> = sqlx::query_scalar::<_, i64>(
            "SELECT version FROM action_windows WHERE id = $1 FOR UPDATE",
        )
        .bind(&window.id.0)
        .fetch_optional(&mut *tx)
        .await?;

        let mut out = window.clone();
        match stored {
            None => {
                sqlx::query(
                    "INSERT INTO action_windows
                        (id, campaign_id, scene_id, kind, status, deadline_ms, version, window_json)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                )
                .bind(&out.id.0)
                .bind(&campaign_id.0)
                .bind(&out.scene_id)
                .bind(kind)
                .bind(status)
                .bind(deadline_ms)
                .bind(out.version)
                .bind(Json(&out))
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
                let res = sqlx::query(
                    "UPDATE action_windows
                        SET scene_id = $2, kind = $3, status = $4, deadline_ms = $5,
                            window_json = $6, version = $7, updated_at = now()
                      WHERE id = $1 AND version = $8",
                )
                .bind(&out.id.0)
                .bind(&out.scene_id)
                .bind(kind)
                .bind(status)
                .bind(deadline_ms)
                .bind(Json(&out))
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
        let row: Option<Json<ActionWindow>> = sqlx::query_scalar::<_, Json<ActionWindow>>(
            "SELECT window_json FROM action_windows
              WHERE campaign_id = $1 AND status IN ('open', 'closing')
              ORDER BY updated_at DESC LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|Json(w)| w))
    }

    async fn get_last_closed_window(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<ActionWindow>> {
        let row: Option<Json<ActionWindow>> = sqlx::query_scalar(
            "SELECT window_json FROM action_windows WHERE campaign_id = $1 AND status = 'closed'
             ORDER BY CAST(window_json->>'opens_at_ms' AS NUMERIC) DESC, updated_at DESC, id DESC
             LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|Json(window)| window))
    }

    async fn get_current_scene_id(&self, campaign_id: &CampaignId) -> Result<Option<String>> {
        let scene_id = sqlx::query_scalar(
            "SELECT scene_id FROM action_windows WHERE campaign_id = $1
              ORDER BY CASE WHEN status IN ('open', 'closing') THEN 0 ELSE 1 END,
                       CAST(window_json->>'opens_at_ms' AS NUMERIC) DESC, updated_at DESC, id DESC
              LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(scene_id)
    }

    async fn list_expired_open_windows(&self, now_ms: u64) -> Result<Vec<ActionWindow>> {
        let rows = sqlx::query_scalar::<_, Json<ActionWindow>>(
            "SELECT w.window_json
               FROM action_windows w
               JOIN campaigns c ON c.id = w.campaign_id
               LEFT JOIN bot_chats bc ON bc.chat_id = c.telegram_chat_id
              WHERE (w.status = 'open' OR w.status = 'closing')
                AND w.deadline_ms <= $1
                AND COALESCE(bc.status, 'active') = 'active'
              ORDER BY w.deadline_ms",
        )
        .bind(to_i64(now_ms)?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(|Json(w)| w).collect())
    }

    async fn close_open_windows_for_campaign(&self, campaign_id: &CampaignId) -> Result<u64> {
        let res = sqlx::query(
            "UPDATE action_windows
                SET status = 'closed',
                    window_json = jsonb_set(
                        jsonb_set(window_json, '{status}', '\"closed\"'::jsonb),
                        '{version}',
                        to_jsonb(version + 1)
                    ),
                    version = version + 1,
                    updated_at = now()
              WHERE campaign_id = $1
                AND status IN ('open', 'closing')",
        )
        .bind(&campaign_id.0)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    async fn save_episode_summary(&self, summary: &EpisodeSummary) -> Result<()> {
        sqlx::query(
            "INSERT INTO episode_summaries (id, campaign_id, episode_number, summary_json, approved)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (campaign_id, episode_number) DO UPDATE SET
                id = excluded.id,
                summary_json = excluded.summary_json,
                approved = excluded.approved,
                updated_at = now()",
        )
        .bind(&summary.id)
        .bind(&summary.campaign_id.0)
        .bind(to_i32(summary.episode_number)?)
        .bind(Json(summary))
        .bind(summary.approved)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_latest_episode_summary(
        &self,
        campaign_id: &CampaignId,
    ) -> Result<Option<EpisodeSummary>> {
        let row: Option<Json<EpisodeSummary>> = sqlx::query_scalar::<_, Json<EpisodeSummary>>(
            "SELECT summary_json FROM episode_summaries
              WHERE campaign_id = $1
              ORDER BY episode_number DESC LIMIT 1",
        )
        .bind(&campaign_id.0)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|Json(s)| s))
    }

    async fn put_ui_callback(&self, cb: &UiCallback) -> Result<()> {
        sqlx::query(
            "INSERT INTO ui_callbacks (token, campaign_id, user_id, action_kind, payload_json, expires_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6)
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
        .bind(Json(&cb.payload))
        .bind(to_i64(cb.expires_at_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn get_ui_callback(&self, token: &str, now_ms: u64) -> Result<Option<UiCallback>> {
        sqlx::query_as::<_, UiCallbackRow>(
            "SELECT token, campaign_id, user_id, action_kind, payload_json, expires_at_ms
               FROM ui_callbacks
              WHERE token = $1 AND expires_at_ms > $2",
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
            "DELETE FROM ui_callbacks WHERE token = $1 AND user_id = $2
             AND expires_at_ms > $3 AND action_kind = 'replace_oneshot'",
        )
        .bind(token)
        .bind(user.0)
        .bind(to_i64(now_ms)?)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    async fn prune_expired_callbacks(&self, now_ms: u64) -> Result<u64> {
        let res = sqlx::query("DELETE FROM ui_callbacks WHERE expires_at_ms <= $1")
            .bind(to_i64(now_ms)?)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    async fn ping(&self) -> Result<()> {
        let _: (i32,) = sqlx::query_as("SELECT 1").fetch_one(&self.pool).await?;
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
             VALUES ($1, $2, $3, $4, $5, $5, $6)
             ON CONFLICT(chat_id) DO UPDATE SET
               chat_type = EXCLUDED.chat_type,
               title = COALESCE(EXCLUDED.title, bot_chats.title),
               status = EXCLUDED.status,
               last_activity_ms = CASE WHEN EXCLUDED.status = 'active' THEN EXCLUDED.last_activity_ms ELSE bot_chats.last_activity_ms END,
               left_at_ms = CASE WHEN EXCLUDED.status = 'active' THEN NULL ELSE COALESCE(EXCLUDED.left_at_ms, bot_chats.left_at_ms) END",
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
                SET turns_count = turns_count + $2,
                    rolls_count = rolls_count + $3,
                    commands_count = commands_count + $4,
                    last_activity_ms = $5
              WHERE chat_id = $1",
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
            turn: i32,
            updated_at: String,
            chat_title: Option<String>,
        }

        let day_ms: u64 = 86_400_000;
        let cutoff_24h = to_i64(now_ms.saturating_sub(day_ms))?;
        let cutoff_7d = to_i64(now_ms.saturating_sub(7 * day_ms))?;

        let agg = sqlx::query_as::<_, ChatAggRow>(
            "SELECT COUNT(*)::bigint AS total_chats,
                    COALESCE(SUM(CASE WHEN status = 'active' THEN 1 ELSE 0 END), 0)::bigint AS active_chats,
                    COALESCE(SUM(CASE WHEN status != 'active' THEN 1 ELSE 0 END), 0)::bigint AS left_chats,
                    COALESCE(SUM(CASE WHEN status = 'active' AND last_activity_ms >= $1 THEN 1 ELSE 0 END), 0)::bigint AS chats_active_24h,
                    COALESCE(SUM(CASE WHEN status = 'active' AND last_activity_ms >= $2 THEN 1 ELSE 0 END), 0)::bigint AS chats_active_7d,
                    COALESCE(SUM(CASE WHEN status = 'active' AND turns_count = 0 THEN 1 ELSE 0 END), 0)::bigint AS chats_zero_turns,
                    COALESCE(SUM(turns_count), 0)::bigint AS total_turns,
                    COALESCE(SUM(rolls_count), 0)::bigint AS total_rolls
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
            sqlx::query_scalar::<_, i64>("SELECT COALESCE(SUM(turn), 0)::bigint FROM campaigns")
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
            "SELECT c.id, c.telegram_chat_id, c.name, c.settings_json::text AS settings_json,
                    c.members_json::text AS members_json, c.turn,
                    to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS updated_at,
                    b.title AS chat_title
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
            auto_cleanup_secs: i32,
            changelog_enabled: bool,
            last_announced_version: Option<String>,
        }
        let row = sqlx::query_as::<_, SettingsRow>(
            "SELECT auto_cleanup_secs, changelog_enabled, last_announced_version
               FROM bot_chats
              WHERE chat_id = $1",
        )
        .bind(chat_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(match row {
            Some(r) => crate::ChatSettings {
                auto_cleanup_secs: u64::try_from(r.auto_cleanup_secs).unwrap_or(300),
                changelog_enabled: r.changelog_enabled,
                last_announced_version: r.last_announced_version,
            },
            None => crate::ChatSettings::default(),
        })
    }

    async fn set_chat_cleanup_secs(&self, chat_id: i64, secs: u64) -> Result<()> {
        let secs_i32 =
            i32::try_from(secs).map_err(|_| StorageError::OutOfRange(i128::from(secs)))?;
        let now = chrono::Utc::now().timestamp_millis();
        sqlx::query(
            "INSERT INTO bot_chats (chat_id, chat_type, status, added_at_ms, last_activity_ms, auto_cleanup_secs)
             VALUES ($1, 'group', 'active', $2, $2, $3)
             ON CONFLICT (chat_id) DO UPDATE SET auto_cleanup_secs = EXCLUDED.auto_cleanup_secs",
        )
        .bind(chat_id)
        .bind(now)
        .bind(secs_i32)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_chat_changelog_enabled(&self, chat_id: i64, enabled: bool) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        sqlx::query(
            "INSERT INTO bot_chats (chat_id, chat_type, status, added_at_ms, last_activity_ms, changelog_enabled)
             VALUES ($1, 'group', 'active', $2, $2, $3)
             ON CONFLICT (chat_id) DO UPDATE SET changelog_enabled = EXCLUDED.changelog_enabled",
        )
        .bind(chat_id)
        .bind(now)
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn set_campaign_thread_id(&self, id: &CampaignId, thread_id: Option<i32>) -> Result<()> {
        sqlx::query("UPDATE campaigns SET telegram_thread_id = $1 WHERE id = $2")
            .bind(thread_id)
            .bind(&id.0)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn set_chat_changelog_thread(&self, chat_id: i64, thread_id: Option<i32>) -> Result<()> {
        sqlx::query("UPDATE bot_chats SET changelog_thread_id = $1 WHERE chat_id = $2")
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
                AND b.changelog_enabled = TRUE
                AND (b.last_announced_version IS NULL OR b.last_announced_version != $1)
              ORDER BY b.last_activity_ms DESC",
        )
        .bind(current_version)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    async fn mark_chat_left(&self, chat_id: i64) -> Result<()> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut tx = self.pool.begin().await?;
        sqlx::query("UPDATE bot_chats SET status = 'left', left_at_ms = $2 WHERE chat_id = $1")
            .bind(chat_id)
            .bind(now_ms)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE action_windows
                SET status = 'closed',
                    window_json = jsonb_set(
                        jsonb_set(window_json, '{status}', '\"closed\"'::jsonb),
                        '{version}',
                        to_jsonb(version + 1)
                    ),
                    version = version + 1,
                    updated_at = now()
              WHERE status IN ('open', 'closing')
                AND campaign_id IN (SELECT id FROM campaigns WHERE telegram_chat_id = $1)",
        )
        .bind(chat_id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("DELETE FROM pending_deliveries WHERE chat_id = $1")
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn mark_chat_changelog_announced(&self, chat_id: i64, version: &str) -> Result<()> {
        sqlx::query(
            "UPDATE bot_chats
                SET last_announced_version = $2
              WHERE chat_id = $1",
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
                (id, campaign_id, chat_id, thread_id, payload_json, attempts, next_attempt_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&delivery.id)
        .bind(&delivery.campaign_id.0)
        .bind(delivery.chat_id)
        .bind(delivery.thread_id)
        .bind(Json(&delivery.payload_json))
        .bind(to_i32(delivery.attempts)?)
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
              WHERE next_attempt_at_ms <= $1 AND attempts < $2
              ORDER BY next_attempt_at_ms ASC
              LIMIT $3",
        )
        .bind(to_i64(now_ms)?)
        .bind(to_i32(max_attempts)?)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(PendingDeliveryRow::into_domain)
            .collect()
    }

    async fn mark_delivery_succeeded(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM pending_deliveries WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn mark_delivery_failed(&self, id: &str, next_attempt_at_ms: u64) -> Result<()> {
        sqlx::query(
            "UPDATE pending_deliveries
                SET attempts = attempts + 1, next_attempt_at_ms = $2
              WHERE id = $1",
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
             VALUES ($1, $2, $3, $4, NOW()::text)
             ON CONFLICT(campaign_id) DO UPDATE SET
                scenario_id = EXCLUDED.scenario_id,
                version = EXCLUDED.version,
                scenario_json = EXCLUDED.scenario_json",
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
            sqlx::query_as("SELECT scenario_json FROM campaign_scenarios WHERE campaign_id = $1")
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
              WHERE c.telegram_chat_id = $1
              ORDER BY c.created_at DESC, c.id DESC
              LIMIT $2",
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
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
             ON CONFLICT (chat_id, day_utc, model, stage) DO UPDATE SET
                calls = llm_usage_daily.calls + EXCLUDED.calls,
                input_tokens = llm_usage_daily.input_tokens + EXCLUDED.input_tokens,
                output_tokens = llm_usage_daily.output_tokens + EXCLUDED.output_tokens,
                cached_tokens = llm_usage_daily.cached_tokens + EXCLUDED.cached_tokens,
                reasoning_tokens = llm_usage_daily.reasoning_tokens + EXCLUDED.reasoning_tokens,
                est_cost_micros = llm_usage_daily.est_cost_micros + EXCLUDED.est_cost_micros",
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
    use dnd_domain::memory::{EpistemicEntry, EpistemicStatus};
    use dnd_domain::model::{CombatMode, Locale, RulesetKind, TurnTriggerMode};
    use dnd_domain::window::{PlayerSlotState, WindowId, WindowKind, WindowStatus};

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn postgres_end_to_end_when_configured() {
        let Ok(url) = std::env::var("TEST_POSTGRES_URL") else {
            return;
        };
        let storage = PostgresStorage::new(&url).await.expect("connect postgres");
        storage.migrate().await.expect("migrate postgres");

        let cid = CampaignId(format!("pg-camp-{}", uuid::Uuid::new_v4()));
        let chat_id = i64::from(rand_chat_id());
        let campaign = Campaign {
            id: cid.clone(),
            telegram_chat_id: chat_id,
            telegram_thread_id: None,
            name: "PG Тестовая кампания".into(),
            settings: CampaignSettings {
                ruleset: RulesetKind::Srd2024,
                combat_mode: CombatMode::TheaterOfTheMind,
                turn_trigger: TurnTriggerMode::Explicit,
                locale: Locale::Ru,
                show_en_terms_hint: false,
            },
            owner: UserId(10),
            members: BTreeMap::from([(UserId(10), CampaignRole::Owner)]),
            turn: TurnNumber(1),
            version: 1,
            initiative_order: Vec::new(),
            active_character: None,
        };

        let saved = storage.upsert_campaign(&campaign).await.expect("insert");
        assert_eq!(saved.version, 1);

        let w1 = ActionWindow {
            id: WindowId(format!("pg-w-{}", uuid::Uuid::new_v4())),
            campaign_id: cid.clone(),
            scene_id: "tavern".into(),
            kind: WindowKind::Action,
            status: WindowStatus::Open,
            opens_at_ms: 1_000,
            deadline_ms: 5_000,
            version: 1,
            scoreboard_message_id: None,
            slots: BTreeMap::from([(UserId(10), PlayerSlotState::Pending)]),
            vote: None,
        };
        storage.upsert_window(&w1).await.expect("open window");

        let mut w2 = w1.clone();
        w2.id = WindowId(format!("pg-w-{}", uuid::Uuid::new_v4()));
        assert!(matches!(
            storage.upsert_window(&w2).await.unwrap_err(),
            StorageError::WindowAlreadyOpen(_)
        ));

        let mut summary =
            EpisodeSummary::new(format!("pg-ep-{}", uuid::Uuid::new_v4()), cid.clone(), 1);
        summary.entries.push(EpistemicEntry::new(
            "e1",
            cid.clone(),
            EpistemicStatus::ObservedFact,
            "Герои вошли в таверну",
            TurnNumber(1),
        ));
        storage
            .save_episode_summary(&summary)
            .await
            .expect("save summary");
        let loaded = storage
            .get_latest_episode_summary(&cid)
            .await
            .expect("load summary")
            .expect("exists");
        assert_eq!(loaded.entries.len(), 1);

        storage
            .add_lore(&cid, "Таверна", "Красный дракон спит под холмом", false)
            .await
            .expect("add lore");
        let hits = storage
            .search_lore(&cid, "дракон", false)
            .await
            .expect("search lore");
        assert_eq!(hits.len(), 1);

        storage.ping().await.expect("pg ping");
        storage
            .upsert_bot_chat(
                campaign.telegram_chat_id,
                "supergroup",
                Some("PG Tavern"),
                "active",
                10_000,
            )
            .await
            .expect("upsert bot chat");
        storage
            .increment_chat_activity(campaign.telegram_chat_id, 1, 2, 3, 11_000)
            .await
            .expect("increment chat activity");
        let stats = storage
            .get_business_stats(12_000)
            .await
            .expect("business stats");
        assert!(stats.active_chats >= 1);
        assert!(stats.total_campaigns >= 1);

        let s = storage
            .get_chat_settings(campaign.telegram_chat_id)
            .await
            .expect("chat settings");
        assert_eq!(s.auto_cleanup_secs, 300);
        assert!(s.changelog_enabled);
        storage
            .set_chat_cleanup_secs(campaign.telegram_chat_id, 180)
            .await
            .expect("set cleanup");
        storage
            .mark_chat_changelog_announced(campaign.telegram_chat_id, "0.3.0")
            .await
            .expect("mark announced");
        let s2 = storage
            .get_chat_settings(campaign.telegram_chat_id)
            .await
            .expect("chat settings 2");
        assert_eq!(s2.auto_cleanup_secs, 180);
        assert_eq!(s2.last_announced_version.as_deref(), Some("0.3.0"));

        let mut next = campaign.clone();
        next.id = CampaignId(format!("pg-camp-{}", uuid::Uuid::new_v4()));
        let mut next_window = w2;
        next_window.campaign_id = next.id.clone();
        let hero = CharacterSheet::new(
            CharacterId(format!("pg-hero-{}", uuid::Uuid::new_v4())),
            next.id.clone(),
            next.owner,
            "Новый герой",
            10,
            12,
        );
        let scenario = dnd_domain::scenario::starter_oneshot_ashen_dawn();
        let mut invalid_window = next_window.clone();
        invalid_window.deadline_ms = u64::MAX;
        assert!(matches!(
            storage
                .create_oneshot(
                    &next,
                    &hero,
                    &invalid_window,
                    &scenario,
                    Some(&saved),
                    Some(&w1),
                )
                .await,
            Err(StorageError::OutOfRange(_))
        ));
        assert_eq!(
            storage.get_open_window(&cid).await.unwrap(),
            Some(w1.clone()),
        );
        assert!(storage.get_campaign(&next.id).await.unwrap().is_none());

        storage
            .create_oneshot(
                &next,
                &hero,
                &next_window,
                &scenario,
                Some(&saved),
                Some(&w1),
            )
            .await
            .expect("replace campaign");
        assert_eq!(
            storage.get_campaign_scenario(&next.id).await.unwrap(),
            Some(scenario),
        );
        assert_eq!(
            storage.get_campaign_by_chat(chat_id).await.unwrap(),
            Some(next.clone()),
        );
        assert_eq!(
            storage.get_open_window(&next.id).await.unwrap(),
            Some(next_window),
        );
        assert!(storage.get_open_window(&cid).await.unwrap().is_none());
        assert_eq!(storage.get_campaign(&cid).await.unwrap(), Some(saved));
    }

    fn rand_chat_id() -> i32 {
        let bytes = *uuid::Uuid::new_v4().as_bytes();
        i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
    }
}
