# Grafana Dashboards for Ironscribe

Ironscribe exposes dual-stack observability out of the box so you can plug it into whichever monitoring stack you run:

1. **`ironscribe-overview.json`** (Grafana Infinity + Loki + Tempo, no Prometheus required)
   - Reads RAM-cached business KPIs, active chats, and recent campaigns from `GET /admin/stats` (refreshed every 30s in memory; optional `ADMIN_STATS_TOKEN` Bearer auth).
   - Computes real-time LLM p50/p95 latency, error rate, token breakdown (input/cached/output), and estimated USD cost from flat JSON logs (`LOG_FORMAT=json`, `target="ironscribe::llm"` and `target="ironscribe::biz"`).
   - Set the `stats_url` variable (default `http://ironscribe:9096/admin/stats`) and `loki_job` (default `ironscribe`).

2. **`ironscribe-prometheus.json`** (Prometheus / VictoriaMetrics / Mimir)
   - Scrapes cardinality-safe OpenMetrics from `GET /metrics`.
   - Tracks business gauges, LLM latency/requests/tokens by stage, end-to-end turn resolution latency, sweeper tick duration, DB conflicts/busy errors, Telegram 429 rate limits, and d20 roll fairness.
