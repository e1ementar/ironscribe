use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use async_trait::async_trait;
use chrono::Utc;
use clap::Parser;
use dnd_ai::openai::{OpenAiCompatibleProvider, OpenAiConfig};
use dnd_ai::provider::{
    CompletionRequest, CompletionResponse, LlmError, LlmProvider, ProviderKind,
};
use dnd_domain::scenario::starter_oneshot_ashen_dawn;
use dnd_engine::TurnCoordinator;
use dnd_storage::{LlmUsageRecord, Storage};
use dnd_telegram::bot::{BotContext, run_polling};
use dnd_telegram::build_styled_bot;
use dnd_telemetry::{Metrics, TelemetryConfig, init_telemetry, spawn_observability_server};
use secrecy::SecretString;
use tracing::{Instrument, info};

#[derive(Debug, Parser)]
#[command(
    name = "ironscribe",
    about = "Ironscribe: AI Dungeon Master Telegram Bot in Rust"
)]
struct Cli {
    /// Database backend: sqlite or postgres
    #[arg(long, env = "DATABASE_BACKEND", default_value = "sqlite")]
    database_backend: String,

    /// Database connection URL
    #[arg(
        long,
        env = "DATABASE_URL",
        default_value = "sqlite://ironscribe.db?mode=rwc"
    )]
    database_url: String,

    /// Telegram bot token
    #[arg(long, env = "TELEGRAM_BOT_TOKEN")]
    telegram_bot_token: Option<String>,

    /// OpenAI-compatible LLM base URL
    #[arg(
        long,
        env = "LLM_BASE_URL",
        default_value = "https://openrouter.ai/api/v1"
    )]
    llm_base_url: String,

    /// LLM API key
    #[arg(long, env = "LLM_API_KEY")]
    llm_api_key: Option<String>,

    /// Primary DM model identifier (narration and scenario generation)
    #[arg(
        long,
        env = "LLM_MODEL_DM",
        default_value = "anthropic/claude-sonnet-4"
    )]
    llm_model_dm: String,

    /// Fast router model identifier (stakes proposals and clarifying questions; defaults to DM model)
    #[arg(long, env = "LLM_MODEL_ROUTER")]
    llm_model_router: Option<String>,

    /// Optional scenario builder model identifier (defaults to DM model)
    #[arg(long, env = "LLM_MODEL_BUILDER")]
    llm_model_builder: Option<String>,

    /// Optional reasoning effort for thinking DM models (e.g. `minimal`, `low`, `medium`)
    #[arg(long, env = "LLM_REASONING_EFFORT")]
    llm_reasoning_effort: Option<String>,

    /// Optional reasoning effort for scenario generation (`create_scenario`; defaults to `low` when `LLM_REASONING_EFFORT` is set)
    #[arg(long, env = "LLM_REASONING_EFFORT_BUILDER")]
    llm_reasoning_effort_builder: Option<String>,

    /// Optional donation/support URL shown when API balance runs out and in `/start` / `/rules`
    #[arg(long, env = "DONATE_URL")]
    donate_url: Option<String>,

    /// Optional Telegram chat ID for admin alerts (e.g. when LLM API balance/quota is exhausted)
    #[arg(long, env = "ADMIN_ALERT_CHAT_ID")]
    admin_alert_chat_id: Option<i64>,

    /// Optional Telegram forum topic/thread ID for admin alerts
    #[arg(long, env = "ADMIN_ALERT_THREAD_ID")]
    admin_alert_thread_id: Option<i32>,

    /// Allow private/localhost LLM URLs (e.g. local Ollama/vLLM)
    #[arg(long, env = "LLM_ALLOW_PRIVATE_URLS", default_value_t = false)]
    llm_allow_private_urls: bool,

    /// Optional HTTP/HTTPS proxy URL for Telegram and LLM requests
    #[arg(long, env = "HTTPS_PROXY")]
    https_proxy: Option<String>,

    /// Optional dedicated proxy URL for Telegram API (overrides `HTTPS_PROXY` for Telegram)
    #[arg(long, env = "TELEGRAM_PROXY")]
    telegram_proxy: Option<String>,

    /// Log output format: pretty or json (use json for Alloy/Loki)
    #[arg(long, env = "LOG_FORMAT", default_value = "pretty")]
    log_format: String,

    /// Bind address for `/metrics`, `/healthz`, and `/admin/stats`
    #[arg(long, env = "METRICS_BIND", default_value = "0.0.0.0:9096")]
    metrics_bind: SocketAddr,

    /// Optional OpenTelemetry OTLP HTTP traces endpoint (e.g. Tempo)
    #[arg(long, env = "OTEL_EXPORTER_OTLP_ENDPOINT")]
    otel_endpoint: Option<String>,

    /// Service name for `OTel` traces
    #[arg(long, env = "OTEL_SERVICE_NAME", default_value = "ironscribe")]
    otel_service_name: String,

    /// Deployment environment label for `OTel` and `GlitchTip`/Sentry
    #[arg(long, env = "DEPLOYMENT_ENVIRONMENT", default_value = "production")]
    deployment_environment: String,

    /// Optional Sentry / `GlitchTip` DSN for error tracking
    #[arg(long, env = "SENTRY_DSN")]
    sentry_dsn: Option<String>,

    /// Optional Bearer token required to read `/admin/stats`
    #[arg(long, env = "ADMIN_STATS_TOKEN")]
    admin_stats_token: Option<String>,

    /// Include chat titles in structured business logs (`false` redacts PII by default)
    #[arg(long, env = "LOG_PII", default_value_t = false)]
    log_pii: bool,

    /// Run database migrations and exit
    #[arg(long, default_value_t = false)]
    migrate_only: bool,
}

struct InstrumentedLlmProvider {
    inner: OpenAiCompatibleProvider,
    metrics: Arc<Metrics>,
    storage: Arc<dyn Storage>,
}

struct InflightGuard(Arc<Metrics>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.0.dec_llm_inflight();
    }
}

#[async_trait]
impl LlmProvider for InstrumentedLlmProvider {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    async fn complete(&self, request: CompletionRequest) -> Result<CompletionResponse, LlmError> {
        let model = request.model.clone();
        let stage = request.stage.as_str();
        self.metrics.inc_llm_inflight();
        let _inflight = InflightGuard(self.metrics.clone());
        let t0 = Instant::now();
        let span = tracing::info_span!("llm.complete", model = %model, stage = stage);
        let res = self.inner.complete(request).instrument(span).await;
        let elapsed = t0.elapsed().as_secs_f64();
        match &res {
            Ok(resp) => {
                let est_cost_micros = self.metrics.record_llm_call(
                    &model,
                    stage,
                    true,
                    elapsed,
                    resp.input_tokens,
                    resp.output_tokens,
                    resp.cached_tokens,
                    resp.reasoning_tokens,
                );
                let rec = LlmUsageRecord {
                    chat_id: 0,
                    day_utc: Utc::now().format("%Y-%m-%d").to_string(),
                    model: dnd_telemetry::bucket_model_name(&model).to_owned(),
                    stage: stage.to_owned(),
                    calls: 1,
                    input_tokens: i64::from(resp.input_tokens),
                    output_tokens: i64::from(resp.output_tokens),
                    cached_tokens: i64::from(resp.cached_tokens),
                    reasoning_tokens: i64::from(resp.reasoning_tokens),
                    est_cost_micros,
                };
                let storage = self.storage.clone();
                tokio::spawn(async move {
                    let _ = storage.record_llm_usage(&rec).await;
                });
            }
            Err(_) => {
                let _ = self
                    .metrics
                    .record_llm_call(&model, stage, false, elapsed, 0, 0, 0, 0);
            }
        }
        res
    }
}

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let version = env!("CARGO_PKG_VERSION").to_owned();

    let _telemetry_guard = init_telemetry(&TelemetryConfig {
        log_format: cli.log_format.clone(),
        otel_endpoint: cli.otel_endpoint.clone(),
        service_name: cli.otel_service_name.clone(),
        environment: cli.deployment_environment.clone(),
        sentry_dsn: cli.sentry_dsn.clone(),
        version: version.clone(),
        db_backend: cli.database_backend.clone(),
        log_pii: cli.log_pii,
    });

    info!(
        backend = %cli.database_backend,
        version = %version,
        "Starting ironscribe"
    );

    let storage = dnd_storage::connect(&cli.database_backend, &cli.database_url).await?;
    storage.migrate().await?;
    info!("Database migrations complete");

    if cli.migrate_only {
        return Ok(());
    }

    let metrics = Arc::new(Metrics::new(&version, &cli.database_backend));
    spawn_observability_server(
        cli.metrics_bind,
        storage.clone(),
        metrics.clone(),
        cli.admin_stats_token.clone(),
    );

    let bot_token = cli
        .telegram_bot_token
        .ok_or_else(|| anyhow::anyhow!("TELEGRAM_BOT_TOKEN is required"))?;
    let llm_api_key = cli
        .llm_api_key
        .ok_or_else(|| anyhow::anyhow!("LLM_API_KEY is required"))?;

    let scenario = starter_oneshot_ashen_dawn();
    scenario
        .validate()
        .map_err(|errs| anyhow::anyhow!("invalid starter scenario: {errs:?}"))?;

    let llm_proxy = cli
        .https_proxy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let telegram_proxy = cli
        .telegram_proxy
        .as_deref()
        .or(cli.https_proxy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let raw_llm = OpenAiCompatibleProvider::new(OpenAiConfig {
        base_url: cli.llm_base_url,
        api_key: SecretString::from(llm_api_key),
        allow_private_urls: cli.llm_allow_private_urls,
        timeout_secs: 120,
        proxy_url: llm_proxy,
    })?;
    let llm: Arc<dyn LlmProvider> = Arc::new(InstrumentedLlmProvider {
        inner: raw_llm,
        metrics: metrics.clone(),
        storage: storage.clone(),
    });

    let normalized_dm_effort = cli
        .llm_reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let builder_effort = cli
        .llm_reasoning_effort_builder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| normalized_dm_effort.as_ref().map(|_| "low".to_owned()));
    let mut coordinator = TurnCoordinator::new(storage, llm, cli.llm_model_dm.clone(), scenario)
        .with_dm_reasoning_effort(normalized_dm_effort)
        .with_builder_reasoning_effort(builder_effort);
    if let Some(router_model) = cli
        .llm_model_router
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        coordinator = coordinator.with_router_model(router_model.to_owned());
    }
    if let Some(builder_model) = cli
        .llm_model_builder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        coordinator = coordinator.with_builder_model(builder_model.to_owned());
    }
    let coordinator = Arc::new(coordinator);

    let mut tg_client_builder =
        teloxide::net::default_reqwest_settings().connect_timeout(Duration::from_secs(15));
    if let Some(proxy_url) = telegram_proxy.as_deref() {
        info!("Configuring outbound HTTP proxy for Telegram client");
        tg_client_builder = tg_client_builder.proxy(reqwest::Proxy::all(proxy_url)?);
    }
    let bot = build_styled_bot(bot_token, tg_client_builder.build()?, metrics.clone());
    let ctx = Arc::new(
        BotContext::new(coordinator, metrics)
            .with_donate_url(cli.donate_url)
            .with_admin_alert_target(cli.admin_alert_chat_id, cli.admin_alert_thread_id),
    );

    info!("Starting Telegram long polling + deadline sweeper");
    run_polling(bot, ctx).await;
    Ok(())
}
