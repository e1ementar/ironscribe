use std::sync::Arc;

use anyhow::Result;
use clap::Parser;
use dnd_ai::openai::{OpenAiCompatibleProvider, OpenAiConfig};
use dnd_domain::scenario::starter_oneshot_ashen_dawn;
use dnd_engine::TurnCoordinator;
use dnd_telegram::bot::{BotContext, run_polling};
use secrecy::SecretString;
use teloxide::Bot;
use tracing::info;
use tracing_subscriber::{EnvFilter, fmt};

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

    /// Primary DM model identifier
    #[arg(
        long,
        env = "LLM_MODEL_DM",
        default_value = "anthropic/claude-sonnet-4"
    )]
    llm_model_dm: String,

    /// Allow private/localhost LLM URLs (e.g. local Ollama/vLLM)
    #[arg(long, env = "LLM_ALLOW_PRIVATE_URLS", default_value_t = false)]
    llm_allow_private_urls: bool,

    /// Optional HTTP/HTTPS proxy URL for Telegram and LLM requests
    #[arg(long, env = "HTTPS_PROXY")]
    https_proxy: Option<String>,

    /// Optional dedicated proxy URL for Telegram API (overrides `HTTPS_PROXY` for Telegram)
    #[arg(long, env = "TELEGRAM_PROXY")]
    telegram_proxy: Option<String>,

    /// Run database migrations and exit
    #[arg(long, default_value_t = false)]
    migrate_only: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    info!(backend = %cli.database_backend, "Starting ironscribe");

    let storage = dnd_storage::connect(&cli.database_backend, &cli.database_url).await?;
    storage.migrate().await?;
    info!("Database migrations complete");

    if cli.migrate_only {
        return Ok(());
    }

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

    let effective_proxy = cli
        .telegram_proxy
        .as_deref()
        .or(cli.https_proxy.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let llm = Arc::new(OpenAiCompatibleProvider::new(OpenAiConfig {
        base_url: cli.llm_base_url,
        api_key: SecretString::from(llm_api_key),
        allow_private_urls: cli.llm_allow_private_urls,
        timeout_secs: 120,
        proxy_url: effective_proxy.clone(),
    })?);

    let coordinator = Arc::new(TurnCoordinator::new(
        storage,
        llm,
        cli.llm_model_dm,
        scenario,
    ));

    let bot = if let Some(proxy_url) = effective_proxy.as_deref() {
        info!("Configuring outbound HTTP proxy for Telegram and LLM clients");
        let client = teloxide::net::default_reqwest_settings()
            .proxy(reqwest::Proxy::all(proxy_url)?)
            .build()?;
        Bot::with_client(bot_token, client)
    } else {
        Bot::new(bot_token)
    };
    let ctx = Arc::new(BotContext::new(coordinator));

    info!("Starting Telegram long polling + deadline sweeper");
    run_polling(bot, ctx).await;
    Ok(())
}
