use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Parser;
use dispatcher::auth::Authenticator;
use dispatcher::client::{ControlClient, Token};
use dispatcher::tls::{ReloadingCert, server_config};
use egress_proxy::{Config, Lookup, Proxy};

#[derive(Parser)]
#[command(
    version,
    about = "The sandboxes' only way out: allow-listed hosts, a byte cap per session, an audit line per connection"
)]
struct Cli {
    #[arg(long, env = "LISTEN_ADDR", default_value = "0.0.0.0:3128")]
    listen: String,
    /// Serving certificate (PEM chain) and key, from the in-cluster CA; reloaded when renewed.
    #[arg(long, env = "TLS_CERT_FILE")]
    tls_cert_file: PathBuf,
    #[arg(long, env = "TLS_KEY_FILE")]
    tls_key_file: PathBuf,
    #[arg(long, env = "TLS_RELOAD_SECS", default_value_t = 30)]
    tls_reload: u64,
    /// The dispatcher's control API, where the proxy asks which session a pod belongs to.
    #[arg(long, env = "DISPATCHER_URL")]
    dispatcher_url: String,
    /// CA bundle to trust for the dispatcher (the in-cluster CA), trusted alone.
    #[arg(long, env = "DISPATCHER_CA_FILE")]
    dispatcher_ca_file: PathBuf,
    /// The proxy's own token for the dispatcher (audience `agent-dispatcher`).
    #[arg(
        long,
        env = "DISPATCHER_TOKEN_FILE",
        default_value = "/var/run/secrets/agent-dispatcher/token"
    )]
    dispatcher_token_file: PathBuf,
    /// Audience the sandboxes' tokens must carry.
    #[arg(long, env = "TOKEN_AUDIENCE", default_value = "agent-egress")]
    token_audience: String,
    /// The service account sandbox pods run as.
    #[arg(
        long,
        env = "SANDBOX_USER",
        default_value = "system:serviceaccount:agent-sandboxes:sandbox"
    )]
    sandbox_user: String,
    /// Close a connection after this many seconds without traffic.
    #[arg(long, env = "IDLE_TIMEOUT_SECS", default_value_t = 300)]
    idle_timeout: u64,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        .with_ansi(std::io::stderr().is_terminal())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    sandbox_protocol::install_crypto_provider();

    // What each session may reach, and how much, comes from its egress profile at the
    // dispatcher, for every connection (ADR-0035).
    let cfg = Config {
        sandbox_user: cli.sandbox_user,
        tls_port: 443,
        http_port: 80,
        allow_private: false,
        idle_timeout: Duration::from_secs(cli.idle_timeout),
    };
    let kube = kube::Client::try_default().await.context("kube client")?;
    let auth = Authenticator::Kube {
        client: kube,
        audience: cli.token_audience,
    };
    let dispatcher = ControlClient::with_ca(
        cli.dispatcher_url,
        Token::File(cli.dispatcher_token_file),
        Some(&cli.dispatcher_ca_file),
    )?;
    tracing::info!(listen = cli.listen, "egress proxy listening");
    let proxy = Arc::new(Proxy::new(cfg, auth, Lookup::Dispatcher(dispatcher)));

    let cert = ReloadingCert::load(cli.tls_cert_file, cli.tls_key_file)?;
    cert.spawn_reloader(Duration::from_secs(cli.tls_reload));
    let listener = tokio::net::TcpListener::bind(&cli.listen)
        .await
        .with_context(|| format!("bind {}", cli.listen))?;
    tokio::select! {
        r = egress_proxy::serve_tls(listener, server_config(cert)?, proxy) => r,
        _ = shutdown() => Ok(()),
    }
}

async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("SIGTERM handler");
    tokio::select! {
        _ = term.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
