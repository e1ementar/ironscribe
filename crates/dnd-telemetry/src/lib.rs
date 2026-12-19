//! Full observability for Ironscribe:
//! - Cardinality-safe Prometheus/OpenMetrics (`GET /metrics`)
//! - O(1)-friendly health probe for Zabbix 8 (`GET /healthz`)
//! - Per-chat and per-campaign business summary JSON for Grafana Infinity (`GET /admin/stats`)
//! - Structured JSON logs for Alloy -> Loki (`LOG_FORMAT=json`, `target = "ironscribe::biz"`)
//! - Optional OpenTelemetry OTLP traces for Tempo (`OTEL_EXPORTER_OTLP_ENDPOINT`)
//! - Optional GlitchTip/Sentry error reporting (`SENTRY_DSN`)

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use dnd_storage::{BusinessStats, Storage};
use opentelemetry::KeyValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::trace::SdkTracerProvider;
use prometheus_client::encoding::text::encode;
use prometheus_client::encoding::{EncodeLabelSet, EncodeLabelValue};
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::metrics::histogram::{Histogram, exponential_buckets};
use prometheus_client::registry::Registry;
use serde::Serialize;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{EnvFilter, Layer};

#[derive(Debug, Clone)]
pub struct TelemetryConfig {
    pub log_format: String,
    pub otel_endpoint: Option<String>,
    pub service_name: String,
    pub environment: String,
    pub sentry_dsn: Option<String>,
    pub version: String,
    pub db_backend: String,
}

pub struct TelemetryGuard {
    _sentry: Option<sentry::ClientInitGuard>,
    tracer_provider: Option<SdkTracerProvider>,
}

impl Drop for TelemetryGuard {
    fn drop(&mut self) {
        if let Some(provider) = self.tracer_provider.take() {
            let _ = provider.shutdown();
        }
    }
}

/// Normalize an OTLP HTTP traces endpoint: trim, strip trailing `/`, and
/// append `/v1/traces` unless already present. Preserves optional `?query`.
#[must_use]
pub fn normalize_otlp_traces_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (base, query) = match trimmed.split_once('?') {
        Some((base, query)) => (base, format!("?{query}")),
        None => (trimmed, String::new()),
    };
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1/traces") {
        format!("{base}{query}")
    } else {
        format!("{base}/v1/traces{query}")
    }
}

/// Initialize tracing (JSON or pretty), optional OpenTelemetry OTLP exporter, and optional GlitchTip/Sentry.
#[must_use]
pub fn init_telemetry(cfg: &TelemetryConfig) -> TelemetryGuard {
    let sentry_guard = cfg
        .sentry_dsn
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|dsn| {
            let mut opts = sentry::ClientOptions::default();
            opts.release = Some(cfg.version.clone().into());
            opts.environment = Some(cfg.environment.clone().into());
            sentry::init((dsn, opts))
        });

    let tracer_provider = cfg
        .otel_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|endpoint| {
            let endpoint = normalize_otlp_traces_endpoint(endpoint);
            let exporter = match opentelemetry_otlp::SpanExporter::builder()
                .with_http()
                .with_endpoint(endpoint.as_str())
                .build()
            {
                Ok(exporter) => exporter,
                Err(err) => {
                    eprintln!("dnd-telemetry: OTLP exporter build failed for `{endpoint}`: {err}");
                    return None;
                }
            };
            let resource = Resource::builder()
                .with_service_name(cfg.service_name.clone())
                .with_attribute(KeyValue::new(
                    "deployment.environment.name",
                    cfg.environment.clone(),
                ))
                .with_attribute(KeyValue::new("service.version", cfg.version.clone()))
                .build();
            Some(
                SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(resource)
                    .build(),
            )
        });

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let fmt_layer = if cfg.log_format.eq_ignore_ascii_case("json") {
        tracing_subscriber::fmt::layer()
            .json()
            .with_current_span(true)
            .with_span_list(false)
            .boxed()
    } else {
        tracing_subscriber::fmt::layer().boxed()
    };

    let otel_layer = tracer_provider.as_ref().map(|provider| {
        let tracer = provider.tracer(cfg.service_name.clone());
        tracing_opentelemetry::layer().with_tracer(tracer)
    });

    #[allow(deprecated)]
    let sentry_layer = sentry_guard.as_ref().map(|_| sentry_tracing::layer());

    let _ = tracing_subscriber::registry()
        .with(env_filter)
        .with(fmt_layer)
        .with(otel_layer)
        .with(sentry_layer)
        .try_init();

    TelemetryGuard {
        _sentry: sentry_guard,
        tracer_provider,
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum UpdateKind {
    Message,
    EditedMessage,
    CallbackQuery,
    MyChatMember,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum ChatTypeLabel {
    Private,
    Group,
    Supergroup,
    Channel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum CommandLabel {
    Start,
    Help,
    Rules,
    NewOneshot,
    Join,
    Rename,
    Pause,
    Resume,
    Status,
    Summary,
    Map,
    Extend,
    Export,
    Cleanup,
    Changelog,
    ChangelogPost,
    ChangelogStatus,
    Topic,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum OutcomeLabel {
    Ok,
    Error,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum MembershipEventLabel {
    Added,
    Removed,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum WindowCloseLabel {
    Early,
    Timeout,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum TokenDirection {
    Input,
    Output,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelValue)]
pub enum ActiveWindowLabel {
    H24,
    D7,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct BuildInfoLabels {
    version: String,
    db_backend: String,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct UpdateLabels {
    kind: UpdateKind,
    chat_type: ChatTypeLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct CommandLabels {
    command: CommandLabel,
    outcome: OutcomeLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct MembershipLabels {
    event: MembershipEventLabel,
    chat_type: ChatTypeLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct WindowCloseLabels {
    reason: WindowCloseLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct D20FaceLabels {
    face: u8,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct LlmRequestLabels {
    model: String,
    outcome: OutcomeLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct TokenLabels {
    direction: TokenDirection,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct ActiveWindowLabels {
    window: ActiveWindowLabel,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct ChatStatusLabels {
    status: &'static str,
}

pub struct Metrics {
    registry: Registry,
    started_at: Instant,
    version: String,
    telegram_updates: Family<UpdateLabels, Counter>,
    commands: Family<CommandLabels, Counter>,
    membership_events: Family<MembershipLabels, Counter>,
    chats_gauge: Family<ChatStatusLabels, Gauge>,
    chats_active_gauge: Family<ActiveWindowLabels, Gauge>,
    campaigns_gauge: Gauge,
    open_windows_gauge: Gauge,
    characters_gauge: Gauge,
    turns_submitted: Counter,
    actions_edited: Counter,
    windows_closed: Family<WindowCloseLabels, Counter>,
    votes_cast: Counter,
    dice_rolls: Counter,
    d20_faces: Family<D20FaceLabels, Counter>,
    map_renders: Counter,
    llm_requests: Family<LlmRequestLabels, Counter>,
    llm_tokens: Family<TokenLabels, Counter>,
    llm_duration: Histogram,
    llm_consecutive_errors: AtomicU64,
    cleanup_deleted: Counter,
    cleanup_cancelled: Counter,
    changelog_announced: Counter,
}

impl Metrics {
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn new(version: &str, db_backend: &str) -> Self {
        let mut registry = Registry::default();

        let build_info = Family::<BuildInfoLabels, Gauge>::default();
        build_info
            .get_or_create(&BuildInfoLabels {
                version: version.to_owned(),
                db_backend: db_backend.to_owned(),
            })
            .set(1);
        registry.register("ironscribe_build_info", "Build metadata", build_info);

        let telegram_updates = Family::<UpdateLabels, Counter>::default();
        registry.register(
            "ironscribe_telegram_updates",
            "Incoming Telegram updates by kind and chat type",
            telegram_updates.clone(),
        );

        let commands = Family::<CommandLabels, Counter>::default();
        registry.register(
            "ironscribe_commands",
            "Telegram bot commands handled",
            commands.clone(),
        );

        let membership_events = Family::<MembershipLabels, Counter>::default();
        registry.register(
            "ironscribe_chat_membership_events",
            "Bot added/removed membership transitions",
            membership_events.clone(),
        );

        let chats_gauge = Family::<ChatStatusLabels, Gauge>::default();
        registry.register(
            "ironscribe_chats",
            "Known Telegram chats by status",
            chats_gauge.clone(),
        );

        let chats_active_gauge = Family::<ActiveWindowLabels, Gauge>::default();
        registry.register(
            "ironscribe_chats_active",
            "Chats with activity in rolling 24h / 7d windows",
            chats_active_gauge.clone(),
        );

        let campaigns_gauge = Gauge::default();
        registry.register(
            "ironscribe_campaigns",
            "Total stored campaigns",
            campaigns_gauge.clone(),
        );

        let open_windows_gauge = Gauge::default();
        registry.register(
            "ironscribe_open_windows",
            "Currently open turn/vote windows",
            open_windows_gauge.clone(),
        );

        let characters_gauge = Gauge::default();
        registry.register(
            "ironscribe_characters",
            "Total created player characters",
            characters_gauge.clone(),
        );

        let turns_submitted = Counter::default();
        registry.register(
            "ironscribe_turns_submitted",
            "Player action replies recorded",
            turns_submitted.clone(),
        );

        let actions_edited = Counter::default();
        registry.register(
            "ironscribe_actions_edited",
            "Player action replies edited before roll",
            actions_edited.clone(),
        );

        let windows_closed = Family::<WindowCloseLabels, Counter>::default();
        registry.register(
            "ironscribe_windows_closed",
            "Turn windows closed early or by deadline timeout",
            windows_closed.clone(),
        );

        let votes_cast = Counter::default();
        registry.register(
            "ironscribe_votes_cast",
            "Group votes cast",
            votes_cast.clone(),
        );

        let dice_rolls = Counter::default();
        registry.register(
            "ironscribe_dice_rolls",
            "Deterministic Rust dice rolls",
            dice_rolls.clone(),
        );

        let d20_faces = Family::<D20FaceLabels, Counter>::default();
        registry.register(
            "ironscribe_d20_faces",
            "Distribution of natural d20 faces (1..=20) for fairness and nat20/nat1 tracking",
            d20_faces.clone(),
        );

        let map_renders = Counter::default();
        registry.register(
            "ironscribe_map_renders",
            "2D tactical PNG battlemaps rendered",
            map_renders.clone(),
        );

        let llm_requests = Family::<LlmRequestLabels, Counter>::default();
        registry.register(
            "ironscribe_llm_requests",
            "Outbound LLM requests by bucketed model and outcome",
            llm_requests.clone(),
        );

        let llm_tokens = Family::<TokenLabels, Counter>::default();
        registry.register(
            "ironscribe_llm_tokens",
            "LLM prompt and completion tokens",
            llm_tokens.clone(),
        );

        let llm_duration = Histogram::new(exponential_buckets(0.25, 2.0, 10));
        registry.register(
            "ironscribe_llm_duration_seconds",
            "LLM request latency in seconds",
            llm_duration.clone(),
        );

        let cleanup_deleted = Counter::default();
        registry.register(
            "ironscribe_cleanup_deleted",
            "Service messages deleted by auto-cleanup",
            cleanup_deleted.clone(),
        );

        let cleanup_cancelled = Counter::default();
        registry.register(
            "ironscribe_cleanup_cancelled",
            "Scheduled cleanups cancelled due to user interaction",
            cleanup_cancelled.clone(),
        );

        let changelog_announced = Counter::default();
        registry.register(
            "ironscribe_changelog_announced",
            "Release changelog announcements delivered to chats",
            changelog_announced.clone(),
        );

        Self {
            registry,
            started_at: Instant::now(),
            version: version.to_owned(),
            telegram_updates,
            commands,
            membership_events,
            chats_gauge,
            chats_active_gauge,
            campaigns_gauge,
            open_windows_gauge,
            characters_gauge,
            turns_submitted,
            actions_edited,
            windows_closed,
            votes_cast,
            dice_rolls,
            d20_faces,
            map_renders,
            llm_requests,
            llm_tokens,
            llm_duration,
            llm_consecutive_errors: AtomicU64::new(0),
            cleanup_deleted,
            cleanup_cancelled,
            changelog_announced,
        }
    }

    pub fn record_update(&self, kind: UpdateKind, chat_type: ChatTypeLabel) {
        self.telegram_updates
            .get_or_create(&UpdateLabels { kind, chat_type })
            .inc();
    }

    pub fn record_command(&self, command: CommandLabel, outcome: OutcomeLabel) {
        self.commands
            .get_or_create(&CommandLabels { command, outcome })
            .inc();
    }

    pub fn record_membership(&self, event: MembershipEventLabel, chat_type: ChatTypeLabel) {
        self.membership_events
            .get_or_create(&MembershipLabels { event, chat_type })
            .inc();
    }

    pub fn record_turn_submitted(&self) {
        self.turns_submitted.inc();
    }

    pub fn record_action_edited(&self) {
        self.actions_edited.inc();
    }

    pub fn record_window_closed(&self, reason: WindowCloseLabel) {
        self.windows_closed
            .get_or_create(&WindowCloseLabels { reason })
            .inc();
    }

    pub fn record_vote_cast(&self) {
        self.votes_cast.inc();
    }

    pub fn record_map_render(&self) {
        self.map_renders.inc();
    }

    pub fn record_cleanup_deleted(&self) {
        self.cleanup_deleted.inc();
    }

    pub fn record_cleanup_cancelled(&self) {
        self.cleanup_cancelled.inc();
    }

    pub fn record_changelog_announced(&self) {
        self.changelog_announced.inc();
    }

    pub fn record_roll(&self, natural_d20: Option<u8>) {
        self.dice_rolls.inc();
        if let Some(face) = natural_d20
            && (1..=20).contains(&face)
        {
            self.d20_faces.get_or_create(&D20FaceLabels { face }).inc();
        }
    }

    pub fn record_llm(
        &self,
        model: &str,
        ok: bool,
        duration_secs: f64,
        input_tokens: u32,
        output_tokens: u32,
    ) {
        let bucket = bucket_model_name(model).to_owned();
        let outcome = if ok {
            self.llm_consecutive_errors.store(0, Ordering::Relaxed);
            OutcomeLabel::Ok
        } else {
            self.llm_consecutive_errors.fetch_add(1, Ordering::Relaxed);
            OutcomeLabel::Error
        };
        self.llm_requests
            .get_or_create(&LlmRequestLabels {
                model: bucket,
                outcome,
            })
            .inc();
        self.llm_duration.observe(duration_secs);
        if input_tokens > 0 {
            self.llm_tokens
                .get_or_create(&TokenLabels {
                    direction: TokenDirection::Input,
                })
                .inc_by(u64::from(input_tokens));
        }
        if output_tokens > 0 {
            self.llm_tokens
                .get_or_create(&TokenLabels {
                    direction: TokenDirection::Output,
                })
                .inc_by(u64::from(output_tokens));
        }
    }

    pub fn refresh_from_stats(&self, stats: &BusinessStats) {
        self.chats_gauge
            .get_or_create(&ChatStatusLabels { status: "active" })
            .set(stats.active_chats);
        self.chats_gauge
            .get_or_create(&ChatStatusLabels { status: "left" })
            .set(stats.left_chats);
        self.chats_active_gauge
            .get_or_create(&ActiveWindowLabels {
                window: ActiveWindowLabel::H24,
            })
            .set(stats.chats_active_24h);
        self.chats_active_gauge
            .get_or_create(&ActiveWindowLabels {
                window: ActiveWindowLabel::D7,
            })
            .set(stats.chats_active_7d);
        self.campaigns_gauge.set(stats.total_campaigns);
        self.open_windows_gauge.set(stats.open_windows);
        self.characters_gauge.set(stats.total_characters);
    }

    #[must_use]
    pub fn encode_openmetrics(&self) -> String {
        let mut buf = String::new();
        let _ = encode(&mut buf, &self.registry);
        buf
    }

    #[must_use]
    pub fn uptime_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    #[must_use]
    pub fn llm_consecutive_errors(&self) -> u64 {
        self.llm_consecutive_errors.load(Ordering::Relaxed)
    }
}

/// Bucket arbitrary model strings to keep Prometheus label cardinality bounded.
#[must_use]
pub fn bucket_model_name(model: &str) -> &'static str {
    let lower = model.to_ascii_lowercase();
    if lower.contains("gemini-4") {
        "gemini-4"
    } else if lower.contains("gemini-3") || lower.contains("flash-lite") {
        "gemini-flash"
    } else if lower.contains("claude") {
        "claude"
    } else if lower.contains("gpt") {
        "gpt"
    } else if lower.contains("qwen") {
        "qwen"
    } else if lower.contains("deepseek") {
        "deepseek"
    } else {
        "other"
    }
}

/// Emit a structured business event to `target = "ironscribe::biz"` for Alloy -> Loki.
pub fn log_biz_event(
    event: &'static str,
    chat_id: i64,
    chat_title: Option<&str>,
    campaign_id: Option<&str>,
    detail: &str,
) {
    tracing::info!(
        target: "ironscribe::biz",
        event = event,
        chat_id = chat_id,
        chat_title = chat_title.unwrap_or(""),
        campaign_id = campaign_id.unwrap_or(""),
        detail = detail,
        "business event"
    );
}

#[derive(Clone)]
struct HttpState {
    storage: Arc<dyn Storage>,
    metrics: Arc<Metrics>,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    version: String,
    uptime_s: u64,
    db: DbHealth,
    llm: LlmHealth,
}

#[derive(Serialize)]
struct DbHealth {
    ok: bool,
    latency_ms: u64,
}

#[derive(Serialize)]
struct LlmHealth {
    consecutive_errors: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

async fn handle_metrics(State(state): State<HttpState>) -> impl IntoResponse {
    let body = state.metrics.encode_openmetrics();
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "application/openmetrics-text; version=1.0.0; charset=utf-8",
        )],
        body,
    )
}

async fn handle_healthz(State(state): State<HttpState>) -> impl IntoResponse {
    let t0 = Instant::now();
    let db_ok = state.storage.ping().await.is_ok();
    let latency_ms = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let consecutive_errors = state.metrics.llm_consecutive_errors();

    let (code, status) = if !db_ok {
        (StatusCode::SERVICE_UNAVAILABLE, "down")
    } else if consecutive_errors >= 5 {
        (StatusCode::OK, "degraded")
    } else {
        (StatusCode::OK, "ok")
    };

    (
        code,
        Json(HealthResponse {
            status,
            version: state.metrics.version.clone(),
            uptime_s: state.metrics.uptime_secs(),
            db: DbHealth {
                ok: db_ok,
                latency_ms,
            },
            llm: LlmHealth { consecutive_errors },
        }),
    )
}

async fn handle_admin_stats(State(state): State<HttpState>) -> impl IntoResponse {
    match state.storage.get_business_stats(now_ms()).await {
        Ok(summary) => {
            state.metrics.refresh_from_stats(&summary);
            (StatusCode::OK, Json(serde_json::json!(summary))).into_response()
        }
        Err(err) => {
            tracing::warn!("admin/stats error: {err}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "failed to load stats" })),
            )
                .into_response()
        }
    }
}

/// Spawn the observability HTTP server (`/metrics`, `/healthz`, `/admin/stats`)
/// and a 30-second background DB gauge refresher.
pub fn spawn_observability_server(
    bind: SocketAddr,
    storage: Arc<dyn Storage>,
    metrics: Arc<Metrics>,
) {
    let refresh_storage = storage.clone();
    let refresh_metrics = metrics.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(tokio::time::Duration::from_secs(30));
        loop {
            ticker.tick().await;
            if let Ok(stats) = refresh_storage.get_business_stats(now_ms()).await {
                refresh_metrics.refresh_from_stats(&stats);
            }
        }
    });

    let state = HttpState { storage, metrics };
    let app = Router::new()
        .route("/metrics", get(handle_metrics))
        .route("/healthz", get(handle_healthz))
        .route("/admin/stats", get(handle_admin_stats))
        .with_state(state);

    tokio::spawn(async move {
        match tokio::net::TcpListener::bind(bind).await {
            Ok(listener) => {
                tracing::info!(addr = %bind, "Observability HTTP server listening (/metrics, /healthz, /admin/stats)");
                if let Err(err) = axum::serve(listener, app).await {
                    tracing::error!("Observability HTTP server error: {err}");
                }
            }
            Err(err) => {
                tracing::error!(addr = %bind, "Failed to bind observability HTTP server: {err}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_encode_openmetrics_and_track_d20_faces() {
        let m = Metrics::new("0.2.0", "sqlite");
        m.record_update(UpdateKind::Message, ChatTypeLabel::Supergroup);
        m.record_command(CommandLabel::NewOneshot, OutcomeLabel::Ok);
        m.record_roll(Some(20));
        m.record_roll(Some(1));
        m.record_llm("gemini-flash-lite-latest", true, 1.4, 250, 120);

        let text = m.encode_openmetrics();
        assert!(text.contains("ironscribe_build_info"));
        assert!(text.contains("ironscribe_d20_faces_total{face=\"20\"} 1"));
        assert!(text.contains("ironscribe_d20_faces_total{face=\"1\"} 1"));
        assert!(text.contains("ironscribe_llm_tokens_total{direction=\"Input\"} 250"));
    }

    #[test]
    fn model_bucketing_bounds_cardinality() {
        assert_eq!(bucket_model_name("gemini-4-hydrogen"), "gemini-4");
        assert_eq!(
            bucket_model_name("gemini-flash-lite-latest"),
            "gemini-flash"
        );
        assert_eq!(bucket_model_name("anthropic/claude-sonnet-4"), "claude");
        assert_eq!(bucket_model_name("custom/my-local-model"), "other");
    }

    #[test]
    fn normalize_otlp_traces_endpoint_appends_traces_path() {
        assert_eq!(
            normalize_otlp_traces_endpoint("http://172.28.8.1:4318"),
            "http://172.28.8.1:4318/v1/traces"
        );
        assert_eq!(
            normalize_otlp_traces_endpoint("http://172.28.8.1:4318/v1/traces/"),
            "http://172.28.8.1:4318/v1/traces"
        );
        assert_eq!(
            normalize_otlp_traces_endpoint("http://172.28.8.1:4318?compression=gzip"),
            "http://172.28.8.1:4318/v1/traces?compression=gzip"
        );
        assert_eq!(normalize_otlp_traces_endpoint(""), "");
    }

    #[test]
    fn otlp_http_span_exporter_delivers_traces_over_http() {
        use opentelemetry::trace::{Tracer, TracerProvider as _};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local OTLP mock");
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept OTLP request");
            let mut buf = [0_u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            req
        });

        let endpoint = normalize_otlp_traces_endpoint(&format!("http://{addr}"));
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(endpoint)
            .build()
            .expect("build OTLP HTTP exporter with reqwest-blocking-client");
        let provider = SdkTracerProvider::builder()
            .with_batch_exporter(exporter)
            .build();
        let tracer = provider.tracer("ironscribe-test");
        tracer.in_span("test_otlp_span", |_| {});
        provider.force_flush().expect("force_flush OTLP spans");
        let _ = provider.shutdown();

        let received = server.join().expect("join OTLP mock server");
        assert!(
            received.starts_with("POST /v1/traces HTTP/"),
            "unexpected OTLP request: {received}"
        );
    }
}
