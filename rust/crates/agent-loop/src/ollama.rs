//! Ollama's native chat API (`/api/chat`), non-streaming, thinking off, with tools.
//!
//! Use the full in-cluster name (`ollama.agent-control.svc.cluster.local`): Ollama rejects `Host`
//! headers ending in `.svc` (ADR-0011).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

#[derive(Clone)]
pub struct Ollama {
    http: reqwest::Client,
    url: String,
    pub model: String,
    num_ctx: u32,
}

/// One tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    /// The assistant message as Ollama returned it, to append to the transcript unchanged.
    pub message: Value,
}

impl Ollama {
    pub fn new(
        url: impl Into<String>,
        model: impl Into<String>,
        num_ctx: u32,
        timeout: Duration,
    ) -> Result<Self> {
        Ok(Self {
            http: {
                dispatcher::tls::install_crypto_provider();
                // Plain HTTP to Ollama; no system roots in the image, so trust none.
                reqwest::Client::builder()
                    .timeout(timeout)
                    .tls_certs_only(Vec::new())
                    .build()?
            },
            url: url.into().trim_end_matches('/').to_string(),
            model: model.into(),
            num_ctx,
        })
    }

    pub async fn chat(&self, messages: &[Value], tools: &[Value]) -> Result<Reply> {
        let body = json!({
            "model": self.model,
            "messages": messages,
            "tools": tools,
            "stream": false,
            "think": false,
            "options": { "num_ctx": self.num_ctx },
        });
        let resp = self
            .http
            .post(format!("{}/api/chat", self.url))
            .json(&body)
            .send()
            .await
            .context("call Ollama")?;
        let status = resp.status();
        if !status.is_success() {
            bail!(
                "Ollama: HTTP {status}: {}",
                resp.text().await.unwrap_or_default().trim()
            );
        }
        let v: Value = resp.json().await.context("parse Ollama reply")?;
        let message = v
            .get("message")
            .cloned()
            .context("Ollama reply has no message")?;
        let content = message["content"].as_str().unwrap_or_default().to_string();
        let tool_calls = message["tool_calls"]
            .as_array()
            .map(|calls| {
                calls
                    .iter()
                    .filter_map(|c| {
                        let f = c.get("function")?;
                        let name = f.get("name")?.as_str()?.to_string();
                        // Arguments are an object; some models send a JSON string instead.
                        let arguments = match f.get("arguments") {
                            Some(Value::String(s)) => {
                                serde_json::from_str(s).unwrap_or(Value::String(s.clone()))
                            }
                            Some(v) => v.clone(),
                            None => json!({}),
                        };
                        Some(ToolCall { name, arguments })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Reply {
            content,
            tool_calls,
            message,
        })
    }
}

/// MCP tool definitions in Ollama's (OpenAI-style) function format.
pub fn tools_from_mcp(tools: &[rmcp::model::Tool]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description.as_deref().unwrap_or_default(),
                    "parameters": Value::Object((*t.input_schema).clone()),
                }
            })
        })
        .collect()
}
