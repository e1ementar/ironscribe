CREATE TABLE campaigns (
    id                TEXT        PRIMARY KEY,
    telegram_chat_id  BIGINT      UNIQUE NOT NULL,
    name              TEXT        NOT NULL,
    settings_json     JSONB       NOT NULL,
    owner_id          BIGINT      NOT NULL,
    members_json      JSONB       NOT NULL,
    turn              INTEGER     NOT NULL,
    version           BIGINT      NOT NULL,
    initiative_json   JSONB       NOT NULL,
    active_character  TEXT,
    created_at        TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at        TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE characters (
    id            TEXT        PRIMARY KEY,
    campaign_id   TEXT        NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    owner_id      BIGINT      NOT NULL,
    sheet_json    JSONB       NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX characters_campaign_idx ON characters (campaign_id);

CREATE TABLE game_events (
    seq           BIGSERIAL  PRIMARY KEY,
    campaign_id   TEXT       NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    at_ms         BIGINT     NOT NULL,
    event_json    JSONB      NOT NULL
);

CREATE INDEX game_events_campaign_seq_idx ON game_events (campaign_id, seq);

CREATE TABLE turn_snapshots (
    campaign_id    TEXT       NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    turn           INTEGER    NOT NULL,
    taken_at_ms    BIGINT     NOT NULL,
    snapshot_json  JSONB      NOT NULL,
    PRIMARY KEY (campaign_id, turn)
);

CREATE TABLE lore_entries (
    id            BIGSERIAL  PRIMARY KEY,
    campaign_id   TEXT       NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    title         TEXT       NOT NULL,
    body          TEXT       NOT NULL,
    is_secret     BOOLEAN    NOT NULL DEFAULT FALSE,
    tsv           TSVECTOR   GENERATED ALWAYS AS (to_tsvector('simple', title || ' ' || body)) STORED
);

CREATE INDEX lore_entries_campaign_idx ON lore_entries (campaign_id);
CREATE INDEX lore_entries_search_idx ON lore_entries USING GIN (tsv);
