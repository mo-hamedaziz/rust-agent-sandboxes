use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use dispatcher::api;
use dispatcher::auth::{Authenticator, Policy};
use dispatcher::profiles::Profiles;
use dispatcher::sandboxes::Sandboxes;
use dispatcher::sessions::{Limits, Sessions};
use dispatcher::tls::{self, ReloadingCert, TlsListener};

mod probe;

#[derive(Parser)]
#[command(
    version,
    about = "Gives each agent session a gVisor sandbox and carries its tool calls"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

// Parsed once at startup: the size of the larger variant does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
    /// Run the dispatcher.
    Serve {
        /// Sandbox API (relays), port 8080.
        #[arg(long, env = "SANDBOX_ADDR", default_value = "0.0.0.0:8080")]
        sandbox_addr: String,
        /// Control API and MCP (agent loop), port 8081.
        #[arg(long, env = "CONTROL_ADDR", default_value = "0.0.0.0:8081")]
        control_addr: String,
        /// Namespace of the sandboxes and of the dispatcher itself.
        #[arg(long, env = "NAMESPACE", default_value = "agent-sandboxes")]
        namespace: String,
        #[arg(long, env = "WARM_POOL", default_value = "sandbox")]
        warm_pool: String,
        /// Service account the sandbox pods run as.
        #[arg(long, env = "SANDBOX_SERVICE_ACCOUNT", default_value = "sandbox")]
        sandbox_service_account: String,
        /// Service accounts allowed on the control API, comma-separated
        /// (`system:serviceaccount:<ns>:<name>`).
        #[arg(
            long,
            env = "CONTROL_CLIENTS",
            value_delimiter = ',',
            default_value = "system:serviceaccount:agent-control:agent-loop"
        )]
        control_clients: Vec<String>,
        /// Service accounts allowed on the egress API (which session a sandbox pod belongs to,
        /// ADR-0034), comma-separated.
        #[arg(
            long,
            env = "EGRESS_CLIENTS",
            value_delimiter = ',',
            default_value = "system:serviceaccount:agent-egress:egress-proxy"
        )]
        egress_clients: Vec<String>,
        /// Control clients that may act for a person (`x-on-behalf-of`), comma-separated.
        #[arg(
            long,
            env = "DELEGATING_CLIENTS",
            value_delimiter = ',',
            default_value = "system:serviceaccount:agent-control:agent-loop"
        )]
        delegating_clients: Vec<String>,
        /// Egress profiles, a JSON file (ConfigMap `egress-profiles`, ADR-0035), re-read on every
        /// use. Missing: only `none`.
        #[arg(
            long,
            env = "EGRESS_PROFILES_FILE",
            default_value = "/etc/egress-profiles/profiles.json"
        )]
        egress_profiles_file: std::path::PathBuf,
        #[arg(long, env = "MAX_SESSIONS", default_value_t = 4)]
        max_sessions: usize,
        /// How long to wait for a claim to be bound to a ready sandbox, in seconds.
        #[arg(long, env = "BIND_TIMEOUT_SECS", default_value_t = 60)]
        bind_timeout: u64,
        /// End sessions without tool calls for this long, in seconds.
        #[arg(long, env = "IDLE_TIMEOUT_SECS", default_value_t = 1800)]
        idle_timeout: u64,
        /// End sessions this long after creation, in seconds.
        #[arg(long, env = "MAX_LIFETIME_SECS", default_value_t = 7200)]
        max_lifetime: u64,
        /// Delete named workspaces unused for this long, in seconds (default 7 days).
        #[arg(long, env = "WORKSPACE_RETENTION_SECS", default_value_t = 7 * 24 * 3600)]
        workspace_retention: u64,
        /// TLS certificate (PEM chain) for both APIs; with TLS_KEY_FILE, serve https (ADR-0023).
        #[arg(long, env = "TLS_CERT_FILE", requires = "tls_key_file")]
        tls_cert_file: Option<std::path::PathBuf>,
        #[arg(long, env = "TLS_KEY_FILE", requires = "tls_cert_file")]
        tls_key_file: Option<std::path::PathBuf>,
        /// How often to check the certificate files for a renewed certificate, in seconds.
        #[arg(long, env = "TLS_RELOAD_SECS", default_value_t = 30)]
        tls_reload: u64,
        /// How often the reaper checks sessions and workspaces, in seconds.
        #[arg(long, env = "REAP_INTERVAL_SECS", default_value_t = 30)]
        reap_interval: u64,
    },
    /// End-to-end check from a client's seat: sessions, MCP tools in the sandbox, isolation.
    Probe(probe::Args),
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

    match Cli::parse().command {
        Command::Probe(args) => probe::run(args).await,
        Command::Serve {
            sandbox_addr,
            control_addr,
            namespace,
            warm_pool,
            sandbox_service_account,
            control_clients,
            egress_clients,
            delegating_clients,
            egress_profiles_file,
            max_sessions,
            bind_timeout,
            idle_timeout,
            max_lifetime,
            workspace_retention,
            tls_cert_file,
            tls_key_file,
            tls_reload,
            reap_interval,
        } => {
            sandbox_protocol::install_crypto_provider();
            let client = kube::Client::try_default().await.context("kube client")?;
            let sandboxes = Sandboxes::Kube {
                client: client.clone(),
                namespace: namespace.clone(),
                warm_pool,
                bind_timeout: Duration::from_secs(bind_timeout),
            };
            let orphaned = sandboxes.delete_orphaned_claims().await?;
            if orphaned > 0 {
                tracing::info!(
                    orphaned,
                    "deleted SandboxClaims left by a previous dispatcher"
                );
            }
            let limits = Limits {
                max_sessions,
                idle_timeout: Duration::from_secs(idle_timeout),
                max_lifetime: Duration::from_secs(max_lifetime),
                workspace_retention: Duration::from_secs(workspace_retention),
            };
            let sessions = Sessions::new(sandboxes, limits);
            sessions.spawn_reaper(Duration::from_secs(reap_interval));
            tracing::info!(?limits, "session limits");
            let authenticator = Authenticator::Kube {
                client,
                audience: sandbox_protocol::TOKEN_AUDIENCE.to_string(),
            };

            let sandbox_policy = Policy {
                authenticator: authenticator.clone(),
                allowed_users: Arc::new(vec![format!(
                    "system:serviceaccount:{namespace}:{sandbox_service_account}"
                )]),
                require_pod: true,
                delegating_users: Arc::new(Vec::new()),
            };
            let egress_policy = Policy {
                authenticator: authenticator.clone(),
                allowed_users: Arc::new(egress_clients.clone()),
                require_pod: false,
                delegating_users: Arc::new(Vec::new()),
            };
            let control_policy = Policy {
                authenticator,
                allowed_users: Arc::new(control_clients.clone()),
                require_pod: false,
                delegating_users: Arc::new(delegating_clients),
            };

            let sandbox_listener = tokio::net::TcpListener::bind(&sandbox_addr).await?;
            let control_listener = tokio::net::TcpListener::bind(&control_addr).await?;
            let sandbox_app = api::sandbox_router(sessions.clone(), sandbox_policy);
            // One port, two routers, each behind its own policy: the agent loop cannot look up
            // pods, and the egress proxy cannot create sessions.
            let profiles = Profiles::from_file(&egress_profiles_file);
            match profiles.list() {
                Ok(list) => tracing::info!(
                    file = %egress_profiles_file.display(),
                    profiles = ?list.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
                    "egress profiles"
                ),
                Err(e) => tracing::warn!("egress profiles: {e:#} (only none until fixed)"),
            }
            let control_app =
                api::control_router(sessions.clone(), control_policy, profiles.clone())
                    .merge(api::egress_router(sessions, egress_policy, profiles));
            tracing::info!(
                sandbox_api = sandbox_addr,
                control_api = control_addr,
                tls = tls_cert_file.is_some(),
                ?control_clients,
                ?egress_clients,
                "dispatcher listening"
            );

            if let (Some(cert), Some(key)) = (tls_cert_file, tls_key_file) {
                let cert = ReloadingCert::load(cert, key)?;
                cert.spawn_reloader(Duration::from_secs(tls_reload));
                let config = tls::server_config(cert)?;
                let sandbox = axum::serve(
                    TlsListener::new(sandbox_listener, config.clone())?,
                    sandbox_app,
                )
                .with_graceful_shutdown(shutdown());
                let control = axum::serve(TlsListener::new(control_listener, config)?, control_app)
                    .with_graceful_shutdown(shutdown());
                tokio::try_join!(async { sandbox.await.context("sandbox API") }, async {
                    control.await.context("control API")
                })?;
            } else {
                tracing::warn!("no TLS_CERT_FILE: serving plain HTTP");
                let sandbox =
                    axum::serve(sandbox_listener, sandbox_app).with_graceful_shutdown(shutdown());
                let control =
                    axum::serve(control_listener, control_app).with_graceful_shutdown(shutdown());
                tokio::try_join!(async { sandbox.await.context("sandbox API") }, async {
                    control.await.context("control API")
                })?;
            }
            Ok(())
        }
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
