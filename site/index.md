# Ironscribe, open-source Rust AI Dungeon Master for Telegram

Ironscribe splits tabletop play cleanly. An OpenAI-compatible LLM narrates scenes, while a deterministic Rust engine owns CSPRNG rolls, deadlines, character sheets, and 2D PNG battlemaps.

Version 0.10.0, released 2026-12-19. Source repository at https://github.com/websanya/ironscribe.

## Built for real group chats, not fragile chat demos

Most AI RPG bots either interrupt every casual message or stall forever when one player gets busy. Ironscribe treats async pacing and verifiable math as first-class constraints.

### Deterministic Rust dice

Formulas like 2d20kh1+5 roll through a local CSPRNG with strict anti-DoS caps. The LLM never invents numbers.

### Stakes before you roll

Reply to a scene and the bot shows understood intent, check, DC, and failure cost before you lock the roll.

### Windows that never stall

Pick 2h, 12h, or 24h windows. Silence never counts as a vote, and /pause lets anyone step away safely.

### Pure-Rust PNG battlemaps

The dnd-map crate computes 5e distances, line of sight, cover, and AoE templates, then sends crisp PNG maps via /map.

### Epistemic campaign memory

Episode summaries separate observed facts, hypotheses, and open questions, backed by SQLite FTS5 or Postgres 19 GIN.

### Foundry and D&D Beyond import

Import native sheets, Foundry VTT dnd5e actors, or D&D Beyond JSON with 256 KiB caps and tenant isolation.

## What ships in v0.1 and what stays out

Clear scope beats vague roadmaps. Here is what is tested and running today, and what is intentionally deferred.

- Storage backends (Tested in CI on every commit). SQLite (WAL + FTS5) and PostgreSQL 19 (JSONB + GIN).
- Rules profiles (CC-BY-4.0 SRD only). SRD 2014, SRD 2024, Rules-Lite, concentration, reactions, 6-monster bestiary.
- LLM providers (Preserves Gemini thought_signature). Any OpenAI-compatible API (OpenRouter, Google AI Studio, Ollama).
- Security controls (Cargo Deny, Trivy, Hadolint). XChaCha20-Poly1305 BYOK encryption, SSRF host guard, forbid(unsafe_code).
- Not in v0.1 (Deferred to Phase 3). Telegram Mini App UI, voice-to-text, private GM whispers.

## Run your own instance in two minutes

```bash
git clone https://github.com/websanya/ironscribe.git
cd ironscribe
cp .env.example .env
# Set TELEGRAM_BOT_TOKEN, LLM_BASE_URL, LLM_API_KEY, LLM_MODEL_DM
docker compose --profile sqlite up -d
```

## Questions

### Does Ironscribe read every message in my Telegram group?

No. Keep BotFather Group Privacy enabled. The bot only receives slash commands, button clicks, and direct replies to its own messages.

### Can the AI fudge dice rolls or ignore character HP?

No. Dice expressions are parsed and rolled in Rust, and HP or item changes pass through clamped engine tools.

### Which LLM providers work out of the box?

Any OpenAI-compatible Chat Completions API with tool calling, including OpenRouter, Google AI Studio, OpenAI, and local Ollama or vLLM (with LLM_ALLOW_PRIVATE_URLS=true).

### What happens if a friend disappears for two days?

The turn window closes on its deadline without punishing the absent hero. When they return, /resume gives a short catch-up.
