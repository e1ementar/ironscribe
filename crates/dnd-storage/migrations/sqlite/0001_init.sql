CREATE TABLE campaigns (
    id                TEXT    PRIMARY KEY,
    telegram_chat_id  INTEGER UNIQUE NOT NULL,
    name              TEXT    NOT NULL,
    settings_json     TEXT    NOT NULL,
    owner_id          INTEGER NOT NULL,
    members_json      TEXT    NOT NULL,
    turn              INTEGER NOT NULL,
    version           INTEGER NOT NULL,
    initiative_json   TEXT    NOT NULL,
    active_character  TEXT,
    created_at        TEXT    NOT NULL,
    updated_at        TEXT    NOT NULL
);

CREATE TABLE characters (
    id            TEXT    PRIMARY KEY,
    campaign_id   TEXT    NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    owner_id      INTEGER NOT NULL,
    sheet_json    TEXT    NOT NULL,
    updated_at    TEXT    NOT NULL
);

CREATE INDEX characters_campaign_idx ON characters (campaign_id);

CREATE TABLE game_events (
    seq           INTEGER  PRIMARY KEY AUTOINCREMENT,
    campaign_id   TEXT     NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    at_ms         INTEGER  NOT NULL,
    event_json    TEXT     NOT NULL
);

CREATE INDEX game_events_campaign_seq_idx ON game_events (campaign_id, seq);

CREATE TABLE turn_snapshots (
    campaign_id    TEXT    NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    turn           INTEGER NOT NULL,
    taken_at_ms    INTEGER NOT NULL,
    snapshot_json  TEXT    NOT NULL,
    PRIMARY KEY (campaign_id, turn)
);

CREATE TABLE lore_entries (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    campaign_id   TEXT    NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    title         TEXT    NOT NULL,
    body          TEXT    NOT NULL,
    is_secret     INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX lore_entries_campaign_idx ON lore_entries (campaign_id);

CREATE VIRTUAL TABLE lore_fts USING fts5(
    title,
    body,
    content = lore_entries,
    content_rowid = id
);

CREATE TRIGGER lore_entries_ai AFTER INSERT ON lore_entries BEGIN
    INSERT INTO lore_fts (rowid, title, body)
    VALUES (new.id, new.title, new.body);
END;

CREATE TRIGGER lore_entries_ad AFTER DELETE ON lore_entries BEGIN
    INSERT INTO lore_fts (lore_fts, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
END;

CREATE TRIGGER lore_entries_au AFTER UPDATE ON lore_entries BEGIN
    INSERT INTO lore_fts (lore_fts, rowid, title, body)
    VALUES ('delete', old.id, old.title, old.body);
    INSERT INTO lore_fts (rowid, title, body)
    VALUES (new.id, new.title, new.body);
END;
