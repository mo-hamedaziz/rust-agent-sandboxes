//! The relay: long-polls the dispatcher for this sandbox's tool calls, hands each one to the
//! executor over the pod's loopback interface, and posts the result back.
//!
//! The relay holds the pod's projected service-account token (audience `agent-dispatcher`); the
//! executor container does not mount it. The token is re-read before every request because the
//! kubelet rotates it.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use sandbox_protocol::{NEXT_PATH, RESULTS_PATH, ToolCall, ToolResult};

use crate::executor;

#[derive(Debug, Clone)]
pub struct Config {
    pub dispatcher_url: String,
    pub token_file: PathBuf,
    /// Executor address, `127.0.0.1:7070` in the pod.
    pub executor_addr: String,
    /// How long the dispatcher may hold a long-poll open.
    pub wait: Duration,
    /// PEM bundle to trust for an `https` dispatcher URL (the in-cluster CA); trusted alone.
    pub ca_file: Option<PathBuf>,
    /// The egress forwarder for the executor's commands (ADR-0034); none: no way out at all.
    pub egress: Option<crate::egress::Config>,
}

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
const RESULT_ATTEMPTS: u32 = 5;

pub async fn run(cfg: Config) -> Result<()> {
    let base = cfg.dispatcher_url.trim_end_matches('/').to_string();
    sandbox_protocol::install_crypto_provider();
    if let Some(egress) = cfg.egress.clone() {
        // Bound before the first poll, so commands never find the port closed in a ready sandbox.
        let listener = tokio::net::TcpListener::bind(&egress.listen)
            .await
            .with_context(|| format!("bind {}", egress.listen))?;
        tokio::spawn(async move {
            if let Err(e) = crate::egress::serve_on(listener, egress).await {
                tracing::error!("egress forwarder stopped: {e:#}");
            }
        });
    }
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .user_agent(concat!("sandbox-worker/", env!("CARGO_PKG_VERSION")));
    // Only the in-cluster CA, never system roots (none in the image anyway); no CA: plain HTTP only.
    let mut certs = Vec::new();
    if let Some(ca_file) = &cfg.ca_file {
        let pem = std::fs::read(ca_file)
            .map_err(|e| anyhow::anyhow!("read {}: {e}", ca_file.display()))?;
        certs = reqwest::Certificate::from_pem_bundle(&pem)?;
    }
    builder = builder.tls_certs_only(certs);
    let client = builder.build()?;
    tracing::info!(dispatcher = %base, tls = cfg.ca_file.is_some(), "relay started");

    let mut backoff = BACKOFF_MIN;
    let mut failing = false;
    loop {
        match next(&client, &base, &cfg).await {
            Ok(maybe_call) => {
                if failing {
                    tracing::info!("dispatcher reachable again");
                    failing = false;
                }
                backoff = BACKOFF_MIN;
                if let Some(call) = maybe_call {
                    let result = match executor::call(&cfg.executor_addr, &call).await {
                        Ok(result) => result,
                        Err(e) => ToolResult::error(
                            &call.id,
                            format!("sandbox executor unavailable: {e:#}"),
                        ),
                    };
                    post_result(&client, &base, &cfg, &result).await;
                }
            }
            Err(e) => {
                // Logged once per outage at warn, then at debug, so a missing dispatcher does not
                // flood the log.
                if failing {
                    tracing::debug!("dispatcher still unreachable: {e:#}");
                } else {
                    tracing::warn!("dispatcher unreachable, retrying with backoff: {e:#}");
                    failing = true;
                }
                tokio::time::sleep(jitter(backoff)).await;
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    }
}

fn token(cfg: &Config) -> Result<String> {
    let token = std::fs::read_to_string(&cfg.token_file)
        .with_context(|| format!("read {}", cfg.token_file.display()))?;
    Ok(token.trim().to_string())
}

async fn next(client: &reqwest::Client, base: &str, cfg: &Config) -> Result<Option<ToolCall>> {
    let resp = client
        .get(format!("{base}{NEXT_PATH}?wait={}", cfg.wait.as_secs()))
        .bearer_auth(token(cfg)?)
        .timeout(cfg.wait + Duration::from_secs(10))
        .send()
        .await?;
    match resp.status() {
        StatusCode::OK => Ok(Some(resp.json().await.context("parse tool call")?)),
        StatusCode::NO_CONTENT => Ok(None),
        status => bail!("{NEXT_PATH}: HTTP {status}"),
    }
}

async fn post_result(client: &reqwest::Client, base: &str, cfg: &Config, result: &ToolResult) {
    let mut delay = BACKOFF_MIN;
    for attempt in 1..=RESULT_ATTEMPTS {
        let sent = async {
            let resp = client
                .post(format!("{base}{RESULTS_PATH}"))
                .bearer_auth(token(cfg)?)
                .json(result)
                .timeout(Duration::from_secs(30))
                .send()
                .await?;
            if !resp.status().is_success() {
                bail!("{RESULTS_PATH}: HTTP {}", resp.status());
            }
            Ok(())
        }
        .await;
        match sent {
            Ok(()) => return,
            Err(e) => {
                tracing::warn!(id = result.id, attempt, "posting result failed: {e:#}");
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
        }
    }
    tracing::error!(
        id = result.id,
        "result dropped after {RESULT_ATTEMPTS} attempts"
    );
}

/// Up to 25% random-ish extra delay, so restarted sandboxes do not retry in lockstep.
fn jitter(d: Duration) -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.subsec_nanos())
        .unwrap_or(0);
    d + d.mul_f64(f64::from(nanos % 250) / 1000.0)
}
