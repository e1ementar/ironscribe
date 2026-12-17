# Ironscribe

[Русская версия](README.ru.md) | [Project page](https://websanya.github.io/ironscribe/)

Ironscribe is an open-source AI Dungeon Master bot for async D&D 5e games in Telegram chats, written in Rust. The language model handles narration and scene flavor, while a deterministic Rust engine owns dice rolls, turn deadlines, character state, and 2D tactical maps.

## Why it exists

Most tabletop bots break down in real Telegram groups in two ways. Either the bot jumps into every casual message and floods the chat, or the LLM invents fake dice results and stalls the whole party waiting for one quiet player.

Ironscribe keeps Telegram Group Privacy enabled so players can discuss plans freely without triggering the bot. A player submits an action explicitly by replying to the current scene, sees the proposed check and failure stakes upfront, locks a real CSPRNG roll from Rust, and lets the window close on schedule or once everyone active is ready.

## What it does

- Deterministic dice parser and CSPRNG roller (`1d20 [15] + 3 = 18`) with strict anti-DoS caps on dice count, sides, and expression length.
- Async turn windows with 2h, 12h, and 24h presets, early close when all active players are ready, `/extend` for owners, and group voting where silence never counts as a vote.
- Stakes-before-roll protocol where the bot confirms understood intent, check, DC, and worst-case failure cost before you click roll (and edits the stakes card in place if you edit your reply).
- Safe `/pause` and `/resume` catch-ups so absent players never get punished or killed offscreen.
- Epistemic episode summaries (`/summary`) separating observed facts, hypotheses, and open questions, plus `/export` to Markdown.
- Pure-Rust 2D battlemap renderer (`dnd-map` on `tiny-skia`) with 5e distances, line of sight, cover, AoE templates, and `/map` PNG delivery in Telegram.
- SRD 2014, SRD 2024, and Rules-Lite rulesets, concentration and reaction helpers, a 6-monster SRD bestiary, and JSON character import from Foundry VTT, D&D Beyond, and native Ironscribe exports.
- Dual storage backends for SQLite (WAL + FTS5) and PostgreSQL 19 (JSONB + GIN search), plus `XChaCha20-Poly1305` encryption for BYOK provider keys.

## Non-goals in v0.1

- No Telegram Mini App UI yet (planned for Phase 3).
- No voice-to-text transcription or automated image generation inside live chats.
- No private whisper channels or hidden GM-only rolls in group chats.
- No non-SRD proprietary D&D content (all bundled mechanics follow CC-BY-4.0 SRD 5.1 and 5.2).

## Quick start

Copy `.env.example` to `.env` and set `TELEGRAM_BOT_TOKEN`, `LLM_BASE_URL`, `LLM_API_KEY`, and `LLM_MODEL_DM` (any OpenAI-compatible API works, including OpenRouter, Google AI Studio, or local Ollama with `LLM_ALLOW_PRIVATE_URLS=true`).

Run with Docker Compose (SQLite profile):

```bash
cp .env.example .env
# Edit .env with your Telegram bot token and LLM API key
docker compose --profile sqlite up -d
```

Or run with PostgreSQL 19:

```bash
docker compose --profile postgres up -d
```

Or build from source (Rust 1.88+):

```bash
cargo build --release --locked -p dnd-app
set -a && source .env && set +a
./target/release/ironscribe
```

## Telegram commands

- `/start` shows the quick guide and confirms Group Privacy rules.
- `/new_oneshot` starts the bundled 5-scene starter adventure and opens the first action window.
- `/join` joins the active party with a level-1 pregen hero (or use the inline buttons).
- `/status` prints the current window scoreboard and remaining time.
- `/summary` shows the latest episode summary with epistemic tags.
- `/map` renders and sends the current tactical battlemap as a PNG image.
- `/pause` and `/resume` pause your hero safely and generate a short catch-up on return.
- `/extend` adds 6 hours to the active window deadline (owner or Co-DM).
- `/export` sends the campaign state, heroes, and latest summary as a Markdown file.

## Workspace layout

- `crates/dnd-domain` holds core models, dice parser, scenario graph, turn windows, and epistemic memory types.
- `crates/dnd-rules` implements SRD 2014, SRD 2024, Rules-Lite, pregens, combat rules, SRD bestiary, and JSON importers.
- `crates/dnd-storage` provides SQLite and PostgreSQL 19 repositories with migrations and full-text search.
- `crates/dnd-ai` wraps OpenAI-compatible providers, SSRF guards, thinking-model `extra_content` passthrough, and `XChaCha20-Poly1305` key encryption.
- `crates/dnd-engine` coordinates turn windows, stakes proposals, deterministic rolls, and strict tool-calling loops.
- `crates/dnd-map` handles 2D grids, line of sight, cover, AoE templates, and pure-Rust PNG rendering.
- `crates/dnd-telegram` runs the `teloxide` bot adapter and background deadline sweeper.
- `crates/dnd-app` ships the `ironscribe` CLI binary.

## Security and licensing

Report vulnerabilities privately via [SECURITY.md](SECURITY.md). Rules attributions live in [ATTRIBUTION.md](ATTRIBUTION.md). Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
