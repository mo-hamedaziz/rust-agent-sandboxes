//! `agent-cli mcp` (ADR-0031): a local MCP server on stdio that gives any MCP client the sandbox
//! tools. Each JSON-RPC message the client writes on stdin goes to the agent loop's `/v1/mcp`
//! (through the Gateway, with the person's token and the in-cluster CA); every answer comes back on
//! stdout. The first `initialize` gets this client its own gVisor sandbox (on `--workspace`, if
//! given, with the egress profile `--egress`, if given); when stdin closes, the sandbox is released.
//!
//! stdout carries only MCP messages; diagnostics go to stderr.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::tokens::{TokenSource, Tokens};

struct Bridge {
    endpoint: String,
    http: reqwest::Client,
    tokens: Tokens,
    session: Mutex<Option<String>>,
    out: tokio::sync::Mutex<tokio::io::Stdout>,
}

pub async fn serve(
    base: &str,
    http: reqwest::Client,
    source: TokenSource,
    workspace: Option<String>,
    egress: Option<String>,
) -> Result<()> {
    let mut endpoint = format!("{}/v1/mcp", base.trim_end_matches('/'));
    // Names are checked by the dispatcher; these are plain [a-z0-9-] when valid.
    let query: Vec<String> = [("workspace", &workspace), ("egress", &egress)]
        .into_iter()
        .filter_map(|(k, v)| v.as_ref().map(|v| format!("{k}={v}")))
        .collect();
    if !query.is_empty() {
        endpoint.push('?');
        endpoint.push_str(&query.join("&"));
    }
    let bridge = Arc::new(Bridge {
        endpoint,
        http,
        tokens: Tokens::new(source),
        session: Mutex::new(None),
        out: tokio::sync::Mutex::new(tokio::io::stdout()),
    });
    // Fail now, not on the first message, if there is no token to be had.
    bridge.tokens.get()?;
    eprintln!(
        "agent-cli mcp: sandbox tools on stdio{}, network {}",
        workspace
            .map(|w| format!(", workspace {w}"))
            .unwrap_or_default(),
        egress.as_deref().unwrap_or("none")
    );

    let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let mut in_flight = tokio::task::JoinSet::new();
    while let Some(line) = lines.next_line().await? {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let bridge = bridge.clone();
        // The initialize answer carries the session id that every later message needs.
        let is_initialize = serde_json::from_str::<Value>(&line)
            .ok()
            .is_some_and(|v| v["method"] == "initialize");
        let task = async move { bridge.relay(line).await };
        if is_initialize {
            task.await;
        } else {
            in_flight.spawn(task);
        }
    }
    while in_flight.join_next().await.is_some() {}
    bridge.close().await;
    Ok(())
}

impl Bridge {
    /// Send one message; write whatever comes back (a JSON body, or server-sent events).
    async fn relay(&self, line: String) {
        let id = serde_json::from_str::<Value>(&line)
            .ok()
            .and_then(|v| v.get("id").cloned());
        match self.post(line).await {
            Ok(messages) => {
                for m in messages {
                    self.write(&m).await;
                }
            }
            Err(e) => {
                eprintln!("agent-cli mcp: {e:#}");
                if let Some(id) = id {
                    let error = json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32000, "message": format!("{e:#}")}});
                    self.write(&error.to_string()).await;
                }
            }
        }
    }

    async fn post(&self, line: String) -> Result<Vec<String>> {
        let mut req = self
            .http
            .post(&self.endpoint)
            .bearer_auth(self.tokens.get()?)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(s) = self.session.lock().unwrap().clone() {
            req = req.header("mcp-session-id", s);
        }
        let resp = req.body(line).send().await?;
        if let Some(s) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            *self.session.lock().unwrap() = Some(s.to_string());
        }
        let status = resp.status();
        let sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|c| c.starts_with("text/event-stream"));
        let body = resp.text().await?;
        if !status.is_success() {
            anyhow::bail!("HTTP {status}: {}", body.trim());
        }
        if body.trim().is_empty() {
            return Ok(Vec::new()); // a notification's 202
        }
        if sse {
            return Ok(body
                .split("\n\n")
                .filter_map(|event| {
                    let data: Vec<&str> = event
                        .lines()
                        .filter_map(|l| l.strip_prefix("data:"))
                        .map(str::trim_start)
                        .collect();
                    (!data.is_empty()).then(|| data.join("\n"))
                })
                .collect());
        }
        // A JSON body: one message, or a batch.
        Ok(match serde_json::from_str::<Value>(&body)? {
            Value::Array(batch) => batch.iter().map(Value::to_string).collect(),
            one => vec![one.to_string()],
        })
    }

    async fn write(&self, message: &str) {
        let mut out = self.out.lock().await;
        let _ = out.write_all(message.as_bytes()).await;
        let _ = out.write_all(b"\n").await;
        let _ = out.flush().await;
    }

    /// Release the sandbox when the client goes away.
    async fn close(&self) {
        let Some(session) = self.session.lock().unwrap().clone() else {
            return;
        };
        let Ok(token) = self.tokens.get() else { return };
        let _ = self
            .http
            .delete(&self.endpoint)
            .bearer_auth(token)
            .header("mcp-session-id", session)
            .send()
            .await;
    }
}
