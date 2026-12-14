use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use agent_loop::agent::{Agent, Config};
use agent_loop::api;
use agent_loop::model::{Api, Model, Settings};
use agent_loop::store::Store;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use dispatcher::auth::{Authenticator, Policy};
use dispatcher::client::{ControlClient, Token};
use dispatcher::tls::{self, ReloadingCert, TlsListener};

#[derive(Parser)]
#[command(
    version,
    about = "Agent loop: local model + tools in per-session gVisor sandboxes"
)]
struct Args {
    #[arg(long, env = "LISTEN_ADDR", default_value = "0.0.0.0:8080")]
    listen: String,
    /// Full in-cluster name: Ollama rejects Host headers ending in `.svc`.
    #[arg(
        long,
        env = "OLLAMA_URL",
        default_value = "http://ollama.agent-control.svc.cluster.local:11434"
    )]
    ollama_url: String,
    /// The model server's API: `ollama` (native /api/chat) or `openai` (/chat/completions) (ADR-0039).
    #[arg(long, env = "MODEL_API", default_value = "ollama")]
    model_api: String,
    /// The model server: for `ollama` the server, for `openai` the API base up to `/v1`. Default:
    /// OLLAMA_URL (with `/v1` for `openai`), so both reach the in-cluster Ollama.
    #[arg(long, env = "MODEL_URL")]
    model_url: Option<String>,
    /// `openai` only: bearer key, from a Secret. Never logged.
    #[arg(long, env = "MODEL_API_KEY", hide_env_values = true)]
    model_api_key: Option<String>,
    /// `openai` only: `reasoning_effort` sent with every call (`none` turns thinking off on Ollama).
    #[arg(long, env = "MODEL_REASONING_EFFORT")]
    model_reasoning_effort: Option<String>,
    /// CA bundle (PEM) to trust for an https MODEL_URL; nothing else is trusted.
    #[arg(long, env = "MODEL_CA_FILE")]
    model_ca_file: Option<PathBuf>,
    /// `none` runs without a model: the agent loop then serves MCP clients only.
    #[arg(long, env = "MODEL", default_value = "qwen3.5:9b")]
    model: String,
    #[arg(long, env = "NUM_CTX", default_value_t = 16384)]
    num_ctx: u32,
    /// Seconds one model call may take.
    #[arg(long, env = "MODEL_TIMEOUT_SECS", default_value_t = 300)]
    model_timeout: u64,
    #[arg(
        long,
        env = "DISPATCHER_URL",
        default_value = "https://dispatcher.agent-sandboxes.svc.cluster.local:8081"
    )]
    dispatcher_url: String,
    /// Projected service-account token for the dispatcher (audience agent-dispatcher), re-read per request.
    #[arg(
        long,
        env = "TOKEN_FILE",
        default_value = "/var/run/secrets/agent-dispatcher/token"
    )]
    token_file: PathBuf,
    /// CA bundle (PEM) to trust for an https DISPATCHER_URL (ADR-0023).
    #[arg(long, env = "DISPATCHER_CA_FILE")]
    dispatcher_ca_file: Option<PathBuf>,
    /// Who may use the agent loop, comma-separated: exact service-account users, or
    /// `system:serviceaccount:<ns>:*` for a whole namespace (ADR-0024).
    #[arg(
        long,
        env = "AGENT_CLIENTS",
        value_delimiter = ',',
        default_value = "system:serviceaccount:agent-users:*,system:serviceaccount:agent-control:scheduled-run"
    )]
    agent_clients: Vec<String>,
    /// SQLite file for durable sessions (ADR-0027), on the agent loop's volume.
    #[arg(long, env = "SESSIONS_DB")]
    sessions_db: Option<PathBuf>,
    /// Delete sessions not used for this long, in seconds (default 30 days).
    #[arg(long, env = "SESSION_RETENTION_SECS", default_value_t = 30 * 24 * 3600)]
    session_retention: u64,
    /// Characters of conversation history sent to the model (about a third of NUM_CTX tokens
    /// leaves room for the tools and the answer).
    #[arg(long, env = "HISTORY_BUDGET_CHARS", default_value_t = 40_000)]
    history_budget_chars: usize,
    /// TLS certificate (PEM chain) and key; with both, serve https only (ADR-0025).
    #[arg(long, env = "TLS_CERT_FILE", requires = "tls_key_file")]
    tls_cert_file: Option<PathBuf>,
    #[arg(long, env = "TLS_KEY_FILE", requires = "tls_cert_file")]
    tls_key_file: Option<PathBuf>,
    /// Namespace of the scheduled runs the UI shows (the agent loop's own).
    #[arg(long, env = "NAMESPACE", default_value = "agent-control")]
    namespace: String,
    /// Audience the callers' tokens must be issued for.
    #[arg(long, env = "AUTH_AUDIENCE", default_value = "agent-loop")]
    auth_audience: String,
    /// Tool rounds per user message before the turn is stopped.
    #[arg(long, env = "MAX_TOOL_ROUNDS", default_value_t = 12)]
    max_tool_rounds: usize,
    /// Close sessions with no turn for this long, in seconds (below the dispatcher's 30 minutes).
    #[arg(long, env = "IDLE_TIMEOUT_SECS", default_value_t = 900)]
    idle_timeout: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,rmcp=warn".into()),
        )
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    // MODEL=none (ADR-0033): no model client at all; MCP, the lists and the UI still work.
    // Settings substituted by Flux may arrive empty: treat an empty value as unset.
    let set = |v: &Option<String>| v.clone().filter(|s| !s.trim().is_empty());
    let api: Api = args.model_api.parse()?;
    let model_url = set(&args.model_url).unwrap_or_else(|| match api {
        Api::Ollama => args.ollama_url.clone(),
        Api::OpenAi => format!("{}/v1", args.ollama_url.trim_end_matches('/')),
    });
    let model = match args.model.as_str() {
        "none" => None,
        model => Some(Model::new(Settings {
            api,
            url: model_url.clone(),
            model: model.to_string(),
            num_ctx: args.num_ctx,
            timeout: Duration::from_secs(args.model_timeout),
            api_key: set(&args.model_api_key),
            reasoning_effort: set(&args.model_reasoning_effort),
            ca_pem: match &args.model_ca_file {
                Some(path) => Some(
                    std::fs::read(path)
                        .with_context(|| format!("read MODEL_CA_FILE {}", path.display()))?,
                ),
                None => None,
            },
        })?),
    };
    let control = ControlClient::with_ca(
        &args.dispatcher_url,
        Token::File(args.token_file),
        args.dispatcher_ca_file.as_deref(),
    )?;
    let (store, stored) = match &args.sessions_db {
        Some(path) => Store::open(path)?,
        None => {
            tracing::warn!("no SESSIONS_DB: sessions are kept in memory only");
            (Store::in_memory()?, Vec::new())
        }
    };
    let agent = Agent::new(
        model,
        control,
        Config {
            max_tool_rounds: args.max_tool_rounds,
            idle_timeout: Duration::from_secs(args.idle_timeout),
            session_retention: Duration::from_secs(args.session_retention),
            history_budget_chars: args.history_budget_chars,
        },
        store,
        stored,
    );
    // Retried in the background: the dispatcher may be restarting at the same time.
    let cleanup = agent.clone();
    tokio::spawn(async move {
        let mut delay = Duration::from_secs(2);
        loop {
            match cleanup.delete_orphaned_sessions().await {
                Ok(n) => {
                    if n > 0 {
                        tracing::info!(
                            n,
                            "deleted dispatcher sessions left by a previous agent loop"
                        );
                    }
                    return;
                }
                Err(e) => {
                    tracing::warn!(
                        "cleaning up old dispatcher sessions, retrying in {delay:?}: {e:#}"
                    );
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_secs(60));
                }
            }
        }
    });
    agent.spawn_reaper(Duration::from_secs(30));

    let listener = tokio::net::TcpListener::bind(&args.listen).await?;
    tracing::info!(
        listen = args.listen,
        model = args.model,
        model_api = %api,
        model_url,
        model_api_key = if set(&args.model_api_key).is_some() { "set" } else { "unset" },
        dispatcher = args.dispatcher_url,
        "agent loop listening"
    );
    let kube = kube::Client::try_default()
        .await
        .context("kube client for TokenReview")?;
    let policy = Policy {
        authenticator: Authenticator::Kube {
            client: kube.clone(),
            audience: args.auth_audience.clone(),
        },
        allowed_users: Arc::new(args.agent_clients.clone()),
        require_pod: false,
        delegating_users: Arc::new(Vec::new()),
    };
    tracing::info!(clients = ?args.agent_clients, audience = args.auth_audience, "caller authentication");
    let app = api::router_with_ui(agent, policy, Some(kube), &args.namespace);
    match (args.tls_cert_file, args.tls_key_file) {
        (Some(cert), Some(key)) => {
            let cert = ReloadingCert::load(cert, key)?;
            cert.spawn_reloader(Duration::from_secs(30));
            let listener = TlsListener::new(listener, tls::server_config(cert)?)?;
            tracing::info!("serving https");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown())
                .await?;
        }
        _ => {
            tracing::warn!("no TLS_CERT_FILE: serving plain HTTP");
            axum::serve(listener, app)
                .with_graceful_shutdown(shutdown())
                .await?;
        }
    }
    Ok(())
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
