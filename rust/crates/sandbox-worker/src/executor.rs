//! The executor: runs tool calls it receives on the pod's loopback interface. It runs in its own
//! container, which holds no credentials, so model-written commands cannot read the relay's token.
//!
//! Loopback TCP rather than a Unix socket on a shared volume: under gVisor each container's view of
//! a shared emptyDir is separate unless runsc mount hints are enabled, so a socket created by one
//! container is invisible to the other. The pod's network namespace is shared in every runtime.
//!
//! Protocol: the client writes one [`ToolCall`] as a JSON line; the executor answers with one
//! [`ToolResult`] as a JSON line and closes the connection.

use std::sync::Arc;

use anyhow::{Context, Result};
use sandbox_protocol::{ToolCall, ToolResult};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::tools;
use crate::workspace::Workspace;

/// Largest request line accepted (a `write` carries the whole file; a workspace push carries an
/// archive of up to 8 MiB, base64-encoded).
const MAX_REQUEST: u64 = 16 * 1024 * 1024;

/// Bind the executor's address. In the pod this is loopback only: the relay is in the same pod and
/// shares the network namespace, and nothing outside the pod can reach the pod's loopback.
pub async fn bind(addr: &str) -> Result<TcpListener> {
    TcpListener::bind(addr)
        .await
        .with_context(|| format!("bind {addr}"))
}

pub async fn serve(listener: TcpListener, ws: Workspace) -> Result<()> {
    tracing::info!(addr = %listener.local_addr()?, workspace = %ws.root().display(), "executor listening");
    let ws = Arc::new(ws);
    loop {
        let (stream, _) = listener.accept().await.context("accept")?;
        let ws = ws.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, &ws).await {
                tracing::warn!("connection failed: {e:#}");
            }
        });
    }
}

async fn handle(stream: TcpStream, ws: &Workspace) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read.take(MAX_REQUEST))
        .read_line(&mut line)
        .await
        .context("read request")?;
    let result = match serde_json::from_str::<ToolCall>(&line) {
        Ok(call) => {
            let (id, tool) = (call.id.clone(), call.call.name());
            let started = std::time::Instant::now();
            let result = tools::run(ws, call).await;
            tracing::info!(
                id,
                tool,
                is_error = result.is_error,
                ms = started.elapsed().as_millis() as u64,
                "tool call"
            );
            result
        }
        Err(e) => ToolResult::error("", format!("invalid tool call: {e}")),
    };
    let mut out = serde_json::to_vec(&result)?;
    out.push(b'\n');
    write.write_all(&out).await.context("write response")?;
    write.shutdown().await.ok();
    Ok(())
}

/// Send one tool call to the executor and wait for its result.
pub async fn call(addr: &str, call: &ToolCall) -> Result<ToolResult> {
    let stream = TcpStream::connect(addr)
        .await
        .with_context(|| format!("connect {addr}"))?;
    let (read, mut write) = stream.into_split();
    let mut req = serde_json::to_vec(call)?;
    req.push(b'\n');
    write.write_all(&req).await.context("send tool call")?;
    let mut line = String::new();
    BufReader::new(read)
        .read_line(&mut line)
        .await
        .context("read tool result")?;
    serde_json::from_str(&line).context("parse tool result")
}
