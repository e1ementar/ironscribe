# Ironscribe, open-source Rust AI Dungeon Master for Telegram

Ironscribe splits tabletop play cleanly. An OpenAI-compatible LLM narrates scenes, while a deterministic Rust engine owns CSPRNG rolls, deadlines, character sheets, and 2D PNG battlemaps.

Version 0.14.4, released 2026-12-21. Source repository at https://github.com/websanya/ironscribe.

## Built for real group chats, not fragile chat demos

Most AI RPG bots either interrupt every casual message or stall forever when one player gets busy. Ironscribe treats async pacing and verifiable math as first-class constraints.

### Deterministic Rust dice and combat

Formulas like 2d20kh1+5 roll through a local CSPRNG with anti-DoS caps. Enemies from a 10-monster SRD bestiary strike hero AC, and two-phase bosses telegraph save attacks.

### Stakes before you roll

Reply to a scene (or write directly in DMs) to see intent, modifier breakdown, DC, failure cost, and an optional safe no-roll path. Natural 20 grants Inspiration.

### Class kits, rest, and 3-act arcs

Fighter, Rogue, Cleric, and Wizard get ability buttons and spell slots (●●○) in /hero, plus /rest trade-offs and level 1-3 perks across Oneshot, Evening, and Saga formats.

### Bot API 10.5 UX and calm windows

Compact single-card turns (/brief) with paginated turn details, ephemeral group /hero cards, non-leaking DM secrets, opt-in /tags, 2h/12h/24h windows, and /pause catch-ups.

### Pure-Rust PNG battlemaps

The dnd-map crate computes 5e distances, line of sight, cover, and AoE templates, then sends crisp PNG maps via /map.

### Epistemic memory and sheet import

Summaries separate pinned clues, facts, and hypotheses, alongside scene tracks, faction standing, and Foundry or D&D Beyond JSON import.

## What ships in v0.13 and what stays out

Clear scope beats vague roadmaps. Below is what is tested in CI and live Telegram, and what is intentionally deferred.

- Storage backends (Atomic turn commits + CI tests). SQLite (dual-pool WAL + FTS5) and PostgreSQL 19 (JSONB + GIN).
- Combat, classes & formats (CC-BY-4.0 SRD only). 10-monster SRD bestiary, 2-phase bosses, class abilities, spell slots, /rest, 1-3 act modes, levels 1-3.
- Telegram Bot API 10.5 (Group Privacy ON; /tags needs tag right). Compact turns (/brief) & details viewer, styled/disabled buttons, ephemeral /hero & DM secrets, /tags, Forum Topics, DM play, /cleanup.
- LLM & observability (Fail-closed /admin/stats). OpenAI-compatible APIs (Google AI Studio (Gemini), OpenRouter, Ollama), OpenMetrics, Loki JSON + Tempo traces.
- Security & optional billing (Cargo Deny, Trivy, Hadolint). DNS/host SSRF guard, private-DM /byok (XChaCha20-Poly1305, off by default), optional Stars XTR (off by default), forbid(unsafe_code).
- Not in v0.13 (Intentionally deferred). Telegram Mini App UI, voice-to-text, live chat image generation.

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
