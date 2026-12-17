# Ironscribe

Open-source AI Dungeon Master bot for Telegram written in Rust.

Ironscribe pairs an AI narrator with a strict, deterministic Rust rules engine so the LLM runs the story while Rust enforces dice math, character sheets, spell slots, conditions, and world state via Tool Calling.

## Highlights

- **Deterministic Rust Rules Engine:** Supports D&D 5e 2014 (SRD 5.1), D&D 5e 2024 (SRD 5.2), and Rules-Lite per campaign.
- **Telegram Native:** Solo 1-on-1 DMs, real-time group sessions, async play-by-post, and supergroup forum topics (IC / OOC / Logs).
- **Dual Database Backend:** SQLite (WAL + FTS5) for single-binary self-hosting, PostgreSQL (JSONB + `tsvector`) for multi-tenant SaaS scaling.
- **Multi-Provider LLM & BYOK:** OpenAI-compatible (OpenRouter, Ollama, vLLM), Anthropic, and Gemini with AEAD-encrypted BYOK keys (`XChaCha20-Poly1305`).
- **Event Sourcing & Safety:** Turn snapshots with `/undo`, interactive roll buttons, secret DM rolls, private whispers, and EN/RU localization.

## Quick Start

```bash
cp .env.example .env
cargo run --bin ironscribe -- --migrate-only
```

## License

Dual-licensed under `MIT OR Apache-2.0`. SRD data packs follow CC-BY-4.0 (see `ATTRIBUTION.md`).
