#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ENV_FILE="${ROOT_DIR}/.env.dev"

if [[ ! -f "${ENV_FILE}" ]]; then
  echo "Missing ${ENV_FILE}. Copy .env.example to .env.dev and set TELEGRAM_BOT_TOKEN + LLM_API_KEY." >&2
  exit 1
fi

mkdir -p "${ROOT_DIR}/.dev-data"

set -a
# shellcheck source=/dev/null
source "${ENV_FILE}"
set +a

echo "Starting Ironscribe Dev locally (DB: ${DATABASE_URL:-sqlite://.dev-data/ironscribe.db}, metrics: http://${METRICS_BIND:-127.0.0.1:9097}/healthz)"
exec cargo run --bin ironscribe
