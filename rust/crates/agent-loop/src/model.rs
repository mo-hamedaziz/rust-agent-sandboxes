//! The model client: one chat call with tools, non-streaming, in one of two dialects (ADR-0039).
//!
//! - **`ollama`** (default): Ollama's native `/api/chat`, thinking off, `num_ctx` set per request.
//!   Use the full in-cluster name (`ollama.agent-control.svc.cluster.local`): Ollama rejects `Host`
//!   headers ending in `.svc` (ADR-0011).
//! - **`openai`**: the OpenAI-style `POST {MODEL_URL}/chat/completions` that vLLM, LM Studio,
//!   llama.cpp's server, Ollama's `/v1` and most hosted providers serve. An optional bearer key; the
//!   server decides the context length.
//!
//! The agent keeps its transcript in one neutral form whichever dialect is in use: Ollama's message
//! shape, where a tool call's `arguments` is a JSON object, plus ids where the model gave them:
//!   `{"role": "assistant", "content": "...", "tool_calls": [{"id": "..", "function": {"name": "..", "arguments": {..}}}]}`
//!   `{"role": "tool", "tool_name": "..", "tool_call_id": "..", "content": ".."}`
//! The OpenAI dialect converts it when sending, so a session stored before (with no ids) continues.

use std::{fmt, str::FromStr, time::Duration};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

/// Which API the model server speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Api {
    Ollama,
    OpenAi,
}

impl FromStr for Api {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "ollama" => Ok(Self::Ollama),
            "openai" => Ok(Self::OpenAi),
            other => bail!("unknown MODEL_API {other:?}: expected ollama or openai"),
        }
    }
}

impl fmt::Display for Api {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Ollama => "ollama",
            Self::OpenAi => "openai",
        })
    }
}

/// How to reach the model.
#[derive(Clone)]
pub struct Settings {
    pub api: Api,
    /// Ollama: the server (`http://host:11434`). OpenAI: the API base, up to and including `/v1`.
    pub url: String,
    pub model: String,
    /// Ollama only: the context window asked for on every call.
    pub num_ctx: u32,
    pub timeout: Duration,
    /// OpenAI only: sent as `Authorization: Bearer …` when set. Never logged.
    pub api_key: Option<String>,
    /// OpenAI only: `reasoning_effort` (for example `none` to turn thinking off) when set.
    pub reasoning_effort: Option<String>,
    /// PEM certificates to trust for an `https` model URL. Nothing else is trusted: the images
    /// have no system roots, so a hosted provider needs its CA bundle mounted.
    pub ca_pem: Option<Vec<u8>>,
}

impl fmt::Debug for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("api", &self.api)
            .field("url", &self.url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<set>"))
            .field("reasoning_effort", &self.reasoning_effort)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct Model {
    http: reqwest::Client,
    settings: Settings,
    pub model: String,
}

/// One tool call requested by the model.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// The model's id for the call, which the result must name (OpenAI); Ollama may give none.
    pub id: Option<String>,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    /// The assistant message in the transcript's neutral form, to append as it is.
    pub message: Value,
}

impl Model {
    pub fn new(settings: Settings) -> Result<Self> {
        dispatcher::tls::install_crypto_provider();
        let roots = match &settings.ca_pem {
            Some(pem) => {
                reqwest::Certificate::from_pem_bundle(pem).context("parse MODEL_CA_FILE")?
            }
            None => Vec::new(),
        };
        let http = reqwest::Client::builder()
            .timeout(settings.timeout)
            .tls_certs_only(roots)
            .build()?;
        let mut settings = settings;
        settings.url = settings.url.trim_end_matches('/').to_string();
        Ok(Self {
            http,
            model: settings.model.clone(),
            settings,
        })
    }

    pub fn api(&self) -> Api {
        self.settings.api
    }

    pub fn url(&self) -> &str {
        &self.settings.url
    }

    pub async fn chat(&self, messages: &[Value], tools: &[Value]) -> Result<Reply> {
        match self.settings.api {
            Api::Ollama => self.chat_ollama(messages, tools).await,
            Api::OpenAi => self.chat_openai(messages, tools).await,
        }
    }

    async fn chat_ollama(&self, messages: &[Value], tools: &[Value]) -> Result<Reply> {
        let body = json!({
            "model": self.model,
            "messages": messages,
            "tools": tools,
            "stream": false,
            "think": false,
            "options": { "num_ctx": self.settings.num_ctx },
        });
        let v = self
            .post(&format!("{}/api/chat", self.settings.url), &body, "Ollama")
            .await?;
        let message = v
            .get("message")
            .cloned()
            .context("Ollama reply has no message")?;
        Ok(reply_from(message))
    }

    async fn chat_openai(&self, messages: &[Value], tools: &[Value]) -> Result<Reply> {
        let mut body = json!({
            "model": self.model,
            "messages": to_openai(messages),
            "stream": false,
        });
        // Strict servers refuse an empty list.
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools.to_vec());
        }
        if let Some(effort) = &self.settings.reasoning_effort {
            body["reasoning_effort"] = Value::String(effort.clone());
        }
        let v = self
            .post(
                &format!("{}/chat/completions", self.settings.url),
                &body,
                "model server",
            )
            .await?;
        let message = v
            .pointer("/choices/0/message")
            .cloned()
            .context("model reply has no choices[0].message")?;
        Ok(reply_from(from_openai(&message)))
    }

    async fn post(&self, url: &str, body: &Value, who: &str) -> Result<Value> {
        let mut req = self.http.post(url).json(body);
        if self.settings.api == Api::OpenAi
            && let Some(key) = &self.settings.api_key
        {
            req = req.bearer_auth(key);
        }
        let resp = req.send().await.with_context(|| format!("call {who}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            // Error bodies are the server's; keep them short in events and logs.
            let text: String = text.trim().chars().take(500).collect();
            bail!("{who}: HTTP {status}: {text}");
        }
        resp.json()
            .await
            .with_context(|| format!("parse {who} reply"))
    }
}

/// Reads the tool calls out of an assistant message in the neutral form.
fn reply_from(message: Value) -> Reply {
    let content = message["content"].as_str().unwrap_or_default().to_string();
    let tool_calls = message["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .filter_map(|c| {
                    let f = c.get("function")?;
                    Some(ToolCall {
                        id: c.get("id").and_then(Value::as_str).map(str::to_string),
                        name: f.get("name")?.as_str()?.to_string(),
                        arguments: arguments_object(f.get("arguments")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Reply {
        content,
        tool_calls,
        message,
    }
}

/// Arguments are an object; OpenAI sends a JSON string, and some models do on Ollama too.
fn arguments_object(arguments: Option<&Value>) -> Value {
    match arguments {
        Some(Value::String(s)) if s.trim().is_empty() => json!({}),
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::String(s.clone())),
        Some(v) => v.clone(),
        None => json!({}),
    }
}

/// An OpenAI assistant message in the neutral form: arguments as objects, ids kept, the rest
/// (reasoning text, refusals, indexes) left out of the transcript.
fn from_openai(message: &Value) -> Value {
    let mut out = json!({
        "role": "assistant",
        "content": message["content"].as_str().unwrap_or_default(),
    });
    if let Some(calls) = message["tool_calls"].as_array().filter(|c| !c.is_empty()) {
        out["tool_calls"] = calls
            .iter()
            .map(|c| {
                json!({
                    "id": c["id"],
                    "function": {
                        "name": c["function"]["name"],
                        "arguments": arguments_object(c["function"].get("arguments")),
                    }
                })
            })
            .collect();
    }
    out
}

/// The neutral transcript as OpenAI messages: every tool call gets an id and string arguments,
/// and every tool result names the call it answers. A session stored before step 15 has no ids;
/// they are made up from positions (`call_<message>_<n>`), and results take them in order.
pub fn to_openai(messages: &[Value]) -> Vec<Value> {
    let mut pending: std::collections::VecDeque<String> = Default::default();
    messages
        .iter()
        .enumerate()
        .map(|(i, m)| match m["role"].as_str().unwrap_or_default() {
            "assistant" => {
                let mut out = Map::new();
                out.insert("role".into(), json!("assistant"));
                out.insert(
                    "content".into(),
                    json!(m["content"].as_str().unwrap_or_default()),
                );
                pending.clear();
                if let Some(calls) = m["tool_calls"].as_array().filter(|c| !c.is_empty()) {
                    let calls: Vec<Value> = calls
                        .iter()
                        .enumerate()
                        .map(|(n, c)| {
                            let id = c["id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| format!("call_{i}_{n}"));
                            pending.push_back(id.clone());
                            let args = &c["function"]["arguments"];
                            let args = match args {
                                Value::String(s) => s.clone(),
                                Value::Null => "{}".to_string(),
                                other => other.to_string(),
                            };
                            json!({
                                "id": id,
                                "type": "function",
                                "function": {"name": c["function"]["name"], "arguments": args},
                            })
                        })
                        .collect();
                    out.insert("tool_calls".into(), Value::Array(calls));
                }
                Value::Object(out)
            }
            "tool" => {
                let id = m["tool_call_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                // Take the matching pending id (or the next one, for a result without an id).
                let id = match id {
                    Some(id) => {
                        pending.retain(|p| *p != id);
                        id
                    }
                    None => pending
                        .pop_front()
                        .unwrap_or_else(|| format!("call_{i}_orphan")),
                };
                json!({"role": "tool", "tool_call_id": id, "content": m["content"]})
            }
            role => json!({"role": role, "content": m["content"]}),
        })
        .collect()
}

/// MCP tool definitions in the OpenAI function format, which Ollama also takes.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_names() {
        assert_eq!("ollama".parse::<Api>().unwrap(), Api::Ollama);
        assert_eq!("openai".parse::<Api>().unwrap(), Api::OpenAi);
        assert!("anthropic".parse::<Api>().is_err());
        assert_eq!(Api::OpenAi.to_string(), "openai");
    }

    #[test]
    fn openai_reply_becomes_neutral() {
        let m = json!({"role": "assistant", "content": null, "reasoning": "hmm", "refusal": null,
            "tool_calls": [{"id": "call_a", "index": 0, "type": "function",
                "function": {"name": "bash", "arguments": "{\"command\":\"uname -r\"}"}}]});
        let r = reply_from(from_openai(&m));
        assert_eq!(r.content, "");
        assert_eq!(
            r.tool_calls,
            vec![ToolCall {
                id: Some("call_a".into()),
                name: "bash".into(),
                arguments: json!({"command": "uname -r"}),
            }]
        );
        assert_eq!(
            r.message.get("reasoning"),
            None,
            "reasoning stays out of the transcript"
        );
    }

    #[test]
    fn empty_or_broken_arguments() {
        assert_eq!(arguments_object(Some(&json!(""))), json!({}));
        assert_eq!(arguments_object(None), json!({}));
        assert_eq!(arguments_object(Some(&json!("{oops"))), json!("{oops"));
    }

    #[test]
    fn transcript_to_openai_keeps_and_makes_ids() {
        let t = vec![
            json!({"role": "system", "content": "s"}),
            json!({"role": "user", "content": "u"}),
            // stored before step 15: no ids anywhere
            json!({"role": "assistant", "content": "", "tool_calls": [
                {"function": {"name": "bash", "arguments": {"command": "a"}}},
                {"function": {"name": "read", "arguments": {"path": "b"}}}]}),
            json!({"role": "tool", "tool_name": "bash", "content": "ra"}),
            json!({"role": "tool", "tool_name": "read", "content": "rb"}),
            // with ids, results answering out of order
            json!({"role": "assistant", "content": "", "tool_calls": [
                {"id": "x1", "function": {"name": "bash", "arguments": {"command": "c"}}},
                {"id": "x2", "function": {"name": "bash", "arguments": "{\"command\":\"d\"}"}}]}),
            json!({"role": "tool", "tool_name": "bash", "tool_call_id": "x2", "content": "rd"}),
            json!({"role": "tool", "tool_name": "bash", "tool_call_id": "x1", "content": "rc"}),
            json!({"role": "assistant", "content": "done", "thinking": "t"}),
        ];
        let o = to_openai(&t);
        assert_eq!(o[0], json!({"role": "system", "content": "s"}));
        assert_eq!(o[2]["tool_calls"][0]["id"], "call_2_0");
        assert_eq!(o[2]["tool_calls"][1]["id"], "call_2_1");
        assert_eq!(o[2]["tool_calls"][0]["type"], "function");
        assert_eq!(
            o[2]["tool_calls"][0]["function"]["arguments"],
            json!("{\"command\":\"a\"}"),
            "arguments are sent as a JSON string"
        );
        assert_eq!(
            o[3],
            json!({"role": "tool", "tool_call_id": "call_2_0", "content": "ra"})
        );
        assert_eq!(o[4]["tool_call_id"], "call_2_1");
        assert_eq!(
            o[5]["tool_calls"][1]["function"]["arguments"],
            json!("{\"command\":\"d\"}")
        );
        assert_eq!(o[6]["tool_call_id"], "x2");
        assert_eq!(o[7]["tool_call_id"], "x1");
        assert_eq!(o[8], json!({"role": "assistant", "content": "done"}));
    }

    #[test]
    fn debug_hides_the_key() {
        let s = Settings {
            api: Api::OpenAi,
            url: "http://m".into(),
            model: "m".into(),
            num_ctx: 1,
            timeout: Duration::from_secs(1),
            api_key: Some("sk-secret".into()),
            reasoning_effort: None,
            ca_pem: None,
        };
        let d = format!("{s:?}");
        assert!(d.contains("<set>") && !d.contains("sk-secret"), "{d}");
    }
}
