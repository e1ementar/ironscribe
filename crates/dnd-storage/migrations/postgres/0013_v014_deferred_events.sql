-- v0.14.0: Durable deferred events with idempotent dedupe keys and chapter-expiry (#39).

CREATE TABLE IF NOT EXISTS deferred_events (
    dedupe_key TEXT PRIMARY KEY,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    source_id TEXT NOT NULL,
    event_kind TEXT NOT NULL,
    effect_key TEXT NOT NULL,
    recipient TEXT NOT NULL,
    reason TEXT NOT NULL,
    created_chapter INTEGER NOT NULL,
    expire_on_chapter_change BOOLEAN NOT NULL DEFAULT FALSE,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'delivered', 'expired')),
    payload_json TEXT NOT NULL,
    created_at_ms BIGINT NOT NULL,
    updated_at_ms BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_deferred_events_campaign_status
    ON deferred_events (campaign_id, status, created_at_ms);
