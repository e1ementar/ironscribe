# Changelog

All notable changes to Ironscribe are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-17

### Added

- Full observability crate (`dnd-telemetry`) with structured JSON/pretty logging (`LOG_FORMAT`), OpenMetrics/Prometheus `/metrics`, DB-backed `/healthz`, and loopback `/admin/stats` JSON business API on `METRICS_BIND` (`127.0.0.1:9096`).
- OpenTelemetry OTLP/HTTP trace exporter (`OTEL_EXPORTER_OTLP_ENDPOINT`) for Tempo/Jaeger and optional Sentry/GlitchTip error reporting (`SENTRY_DSN`).
- Persistent Telegram chat registry (`bot_chats` migration `0003` for SQLite and PostgreSQL 19) tracking installed/active/left chats, turns, rolls, commands, and last activity, plus business-event logs (`target="ironscribe::biz"`), LLM latency/token metrics, and d20 fairness counters.
- Provisioned Grafana dashboard template (`deploy/grafana/ironscribe-overview.json`) with KPI cards, chat/campaign tables, Loki business-event stream, and Tempo trace search.

## [0.1.1] - 2026-12-17

### Added

- Explicit outbound proxy support (`HTTPS_PROXY` and `TELEGRAM_PROXY`) for both Telegram Bot API and OpenAI-compatible LLM clients.
- Group-join welcome message (`my_chat_member`), plain-Russian `/rules` and `/help` guides without technical jargon, and automatic command menu registration.

## [0.1.0] - 2026-12-17

### Added

- Cargo workspace in Rust (edition 2024, `#![forbid(unsafe_code)]`) split into domain, rules, storage, memory, AI, engine, i18n, tactical map, Telegram, and CLI crates.
- Deterministic dice expression parser and CSPRNG roller with anti-DoS caps and compact output (`1d20 [15] + 3 = 18`).
- D&D 5e rulesets for SRD 2014, SRD 2024, and Rules-Lite, plus four starter level-1 pregen heroes, concentration checks, reactions, opportunity attacks, and a 6-monster SRD bestiary.
- Character JSON importer supporting native Ironscribe sheets, Foundry VTT `dnd5e` actor exports, and D&D Beyond character JSON (256 KiB payload cap, tenant isolation).
- Async turn-window engine with 2h/12h/24h presets, reply-to-scene action capture, edit-in-place stakes cards, group voting with tie-breakers, safe `/pause` and `/resume` catch-ups, `/extend`, and `/export` to Markdown.
- Dual storage backends for SQLite (WAL + FTS5) and PostgreSQL 19 (JSONB + GIN full-text search) with optimistic locking and automatic migrations.
- OpenAI-compatible LLM client with SSRF host checks, `XChaCha20-Poly1305` BYOK key encryption, and multi-turn `extra_content` (`thought_signature`) forwarding for thinking models.
- Pure-Rust 2D tactical battlemap renderer (`dnd-map` on `tiny-skia 0.12`) with 5e Chebyshev distance, line of sight, half/three-quarters cover, AoE templates, and `/map` PNG delivery in Telegram.
- Hardened multi-stage distroless `Dockerfile`, `docker-compose.yml` for SQLite and PostgreSQL 19, and GitHub Actions CI/CD (tests, Cargo Deny, Hadolint, actionlint, Trivy, GHCR releases, and GitHub Pages).
