-- v0.12.0: O(1) campaign projections, party secrets, opt-in member role tags,
-- Telegram Stars (XTR) payment ledger/entitlements, and encrypted BYOK keys.

ALTER TABLE bot_chats ADD COLUMN IF NOT EXISTS tags_enabled BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE IF NOT EXISTS campaign_projections (
    campaign_id TEXT PRIMARY KEY REFERENCES campaigns(id) ON DELETE CASCADE,
    state_json TEXT NOT NULL,
    updated_at_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS party_secrets (
    id TEXT PRIMARY KEY,
    campaign_id TEXT NOT NULL REFERENCES campaigns(id) ON DELETE CASCADE,
    recipient_user_id BIGINT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    revealed_to_party BOOLEAN NOT NULL DEFAULT FALSE,
    created_at_ms BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_party_secrets_campaign_user
    ON party_secrets (campaign_id, recipient_user_id);

CREATE TABLE IF NOT EXISTS chat_member_tags (
    chat_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    original_tag TEXT,
    active_role_tag TEXT,
    updated_at_ms BIGINT NOT NULL,
    PRIMARY KEY (chat_id, user_id)
);

CREATE TABLE IF NOT EXISTS star_payments (
    telegram_payment_charge_id TEXT PRIMARY KEY,
    user_id BIGINT NOT NULL,
    chat_id BIGINT NOT NULL,
    product_kind TEXT NOT NULL,
    amount_xtr INTEGER NOT NULL,
    payload TEXT NOT NULL,
    refunded BOOLEAN NOT NULL DEFAULT FALSE,
    created_at_ms BIGINT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_star_payments_chat_created
    ON star_payments (chat_id, created_at_ms);

CREATE TABLE IF NOT EXISTS chat_entitlements (
    chat_id BIGINT PRIMARY KEY,
    evening_credits INTEGER NOT NULL DEFAULT 0 CHECK (evening_credits >= 0),
    saga_credits INTEGER NOT NULL DEFAULT 0 CHECK (saga_credits >= 0),
    patron_until_ms BIGINT,
    updated_at_ms BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_byok_keys (
    chat_id BIGINT PRIMARY KEY,
    aad_chat_id BIGINT NOT NULL,
    owner_user_id BIGINT NOT NULL,
    base_url TEXT NOT NULL,
    model_dm TEXT NOT NULL,
    model_router TEXT,
    encrypted_api_key TEXT NOT NULL,
    updated_at_ms BIGINT NOT NULL
);
