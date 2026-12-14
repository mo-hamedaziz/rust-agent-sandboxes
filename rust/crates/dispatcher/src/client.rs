//! Client side of the dispatcher: the control API (sessions) and the per-session MCP endpoint.
//! Used by the probe and by the agent loop.

use anyhow::{Context, Result, bail};
use rmcp::model::{CallToolRequestParams, CallToolResult, ProtocolVersion, Tool};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientLifecycleMode, ClientServiceExt};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Clone, Deserialize)]
pub struct CreatedSession {
    pub id: String,
    pub sandbox: String,
    /// Path of the session's MCP endpoint, relative to the control API base URL.
    pub mcp: String,
    /// The named workspace the sandbox mounts, if any.
    #[serde(default)]
    pub workspace: Option<String>,
    /// The session's egress profile (ADR-0035).
    #[serde(default = "none_profile")]
    pub egress: String,
}

fn none_profile() -> String {
    crate::profiles::NONE.to_string()
}

/// A named workspace, as the dispatcher lists it.
#[derive(Debug, Clone, Deserialize, serde::Serialize, PartialEq)]
pub struct Workspace {
    pub name: String,
    pub last_used_unix: Option<u64>,
    pub in_use: bool,
}

/// A refusal from the dispatcher, with its HTTP status, so callers can pass it on.
#[derive(Debug, thiserror::Error)]
#[error("{what}: HTTP {status}: {message}")]
pub struct ApiError {
    pub what: &'static str,
    pub status: u16,
    pub message: String,
}

async fn refusal(what: &'static str, resp: reqwest::Response) -> anyhow::Error {
    let status = resp.status().as_u16();
    let body = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.trim().to_string());
    ApiError {
        what,
        status,
        message,
    }
    .into()
}

/// Where the client's bearer token comes from.
#[derive(Debug, Clone)]
pub enum Token {
    Static(String),
    /// A projected service-account token, re-read before every request: the kubelet rotates it,
    /// and a long session would otherwise outlive it.
    File(std::path::PathBuf),
}

impl Token {
    pub fn get(&self) -> Result<String> {
        match self {
            Token::Static(t) => Ok(t.clone()),
            Token::File(path) => Ok(std::fs::read_to_string(path)
                .with_context(|| format!("read token {}", path.display()))?
                .trim()
                .to_string()),
        }
    }
}

impl From<&str> for Token {
    fn from(t: &str) -> Self {
        Token::Static(t.to_string())
    }
}

/// The session a sandbox pod belongs to, as the egress proxy sees it (ADR-0034), with what its
/// egress profile allows (ADR-0035).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct EgressSession {
    pub session: String,
    pub owner: String,
    pub egress: String,
    /// Host names the session may reach (exact, or `*.domain`).
    pub hosts: Vec<String>,
    /// Bytes both ways together the session may move.
    pub byte_cap: u64,
}

#[derive(Clone)]
pub struct ControlClient {
    base: String,
    token: Token,
    http: reqwest::Client,
    /// The person this client acts for (`x-on-behalf-of`); the dispatcher accepts it only from
    /// delegating clients.
    on_behalf: Option<String>,
}

impl ControlClient {
    /// A plain-HTTP client (tests).
    pub fn new(base: impl Into<String>, token: impl Into<Token>) -> Self {
        Self::with_ca(base, token, None).expect("HTTP client without a CA file")
    }

    /// With `ca_file`, an https base URL is verified against that bundle only (ADR-0023).
    pub fn with_ca(
        base: impl Into<String>,
        token: impl Into<Token>,
        ca_file: Option<&std::path::Path>,
    ) -> Result<Self> {
        Ok(Self {
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
            http: crate::tls::http_client(ca_file)?,
            on_behalf: None,
        })
    }

    /// The same client, acting for `person`: sessions and workspaces it creates belong to them.
    pub fn acting_for(&self, person: &str) -> Self {
        Self {
            on_behalf: Some(person.to_string()),
            ..self.clone()
        }
    }

    /// A request with the bearer token and, when acting for someone, the delegation header.
    /// Public for proxies (the agent loop's `/v1/mcp`).
    pub fn request(&self, method: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(self.token.get()?);
        if let Some(person) = &self.on_behalf {
            req = req.header(crate::auth::ON_BEHALF_HEADER, person);
        }
        Ok(req)
    }

    /// The session bound to sandbox pod `pod` (with UID `uid`), or `None` when it has none. Only
    /// the egress proxy's identity may ask.
    pub async fn egress_session(&self, pod: &str, uid: &str) -> Result<Option<EgressSession>> {
        // Pod names and UIDs are lowercase alphanumerics, '-' and '.': nothing to escape.
        let plain = |s: &str| {
            !s.is_empty()
                && s.len() <= 253
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        };
        anyhow::ensure!(plain(pod) && plain(uid), "invalid pod name or UID");
        let path = format!(
            "{}?uid={uid}",
            crate::api::EGRESS_POD_PATH.replace("{pod}", pod)
        );
        let resp = self
            .request(reqwest::Method::GET, &path)?
            .timeout(std::time::Duration::from_secs(10))
            .send()
            .await
            .context("egress session lookup")?;
        match resp.status() {
            reqwest::StatusCode::OK => Ok(Some(resp.json().await.context("parse egress session")?)),
            reqwest::StatusCode::NOT_FOUND => Ok(None),
            _ => Err(refusal("egress session lookup", resp).await),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Start a session; with `workspace`, on that named workspace (created on first use).
    pub async fn create_session(&self, workspace: Option<&str>) -> Result<CreatedSession> {
        self.create_session_with(workspace, None).await
    }

    /// A new session on `workspace`, with the egress profile `egress` (`none` when absent).
    pub async fn create_session_with(
        &self,
        workspace: Option<&str>,
        egress: Option<&str>,
    ) -> Result<CreatedSession> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/sessions")?
            .json(&serde_json::json!({ "workspace": workspace, "egress": egress }))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("create session", resp).await);
        }
        resp.json().await.context("parse session")
    }

    /// The egress profiles a session may be created with.
    pub async fn egress_profiles(&self) -> Result<Vec<crate::profiles::NamedProfile>> {
        let resp = self
            .request(reqwest::Method::GET, crate::api::EGRESS_PROFILES_PATH)?
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("list egress profiles", resp).await);
        }
        resp.json().await.context("parse egress profiles")
    }

    /// This client's named workspaces.
    pub async fn list_workspaces(&self) -> Result<Vec<Workspace>> {
        let resp = self
            .request(reqwest::Method::GET, "/v1/workspaces")?
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("list workspaces", resp).await);
        }
        resp.json().await.context("parse workspaces")
    }

    /// Delete a named workspace and its files.
    pub async fn delete_workspace(&self, name: &str) -> Result<()> {
        let resp = self
            .request(reqwest::Method::DELETE, &format!("/v1/workspaces/{name}"))?
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("delete workspace", resp).await);
        }
        Ok(())
    }

    /// Unpack a gzip-compressed tar into a named workspace, created if needed (ADR-0036).
    /// Returns the sandbox's summary of what it wrote and skipped.
    pub async fn push_files(
        &self,
        name: &str,
        archive: impl Into<reqwest::Body>,
    ) -> Result<String> {
        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/v1/workspaces/{name}/files"),
            )?
            .header(reqwest::header::CONTENT_TYPE, "application/gzip")
            .body(archive)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("push files", resp).await);
        }
        let body: Value = resp.json().await.context("parse push result")?;
        Ok(body["summary"].as_str().unwrap_or_default().to_string())
    }

    /// Pack a named workspace into a gzip-compressed tar, leaving out paths matching `exclude`.
    /// Returns the archive and the sandbox's summary.
    pub async fn pull_files(&self, name: &str, exclude: &[String]) -> Result<(Vec<u8>, String)> {
        let query: Vec<(&str, &str)> = exclude.iter().map(|e| ("exclude", e.as_str())).collect();
        let resp = self
            .request(
                reqwest::Method::GET,
                &format!("/v1/workspaces/{name}/files"),
            )?
            .query(&query)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(refusal("pull files", resp).await);
        }
        let summary = resp
            .headers()
            .get(crate::api::SUMMARY_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = resp.bytes().await.context("read archive")?;
        Ok((bytes.to_vec(), summary))
    }

    /// IDs of this client's sessions.
    pub async fn list_sessions(&self) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        struct Listed {
            id: String,
        }
        let resp = self
            .request(reqwest::Method::GET, "/v1/sessions")?
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("list sessions: HTTP {}", resp.status());
        }
        let listed: Vec<Listed> = resp.json().await.context("parse sessions")?;
        Ok(listed.into_iter().map(|s| s.id).collect())
    }

    /// Whether the dispatcher still has this session (it ends idle, old or lost ones itself).
    pub async fn session_exists(&self, id: &str) -> Result<bool> {
        let resp = self
            .request(reqwest::Method::GET, &format!("/v1/sessions/{id}"))?
            .send()
            .await?;
        match resp.status().as_u16() {
            200 => Ok(true),
            404 => Ok(false),
            s => bail!("get session: HTTP {s}"),
        }
    }

    pub async fn delete_session(&self, id: &str) -> Result<()> {
        let resp = self
            .request(reqwest::Method::DELETE, &format!("/v1/sessions/{id}"))?
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("delete session: HTTP {}", resp.status());
        }
        Ok(())
    }

    /// Connect to a session's MCP endpoint. The token is read now; connect again for later calls
    /// once it may have rotated (the agent loop connects per turn).
    pub async fn mcp(&self, session: &CreatedSession, lifecycle: Lifecycle) -> Result<McpSession> {
        let config =
            StreamableHttpClientTransportConfig::with_uri(format!("{}{}", self.base, session.mcp))
                .auth_header(self.token.get()?)
                .custom_headers(
                    self.on_behalf
                        .iter()
                        .filter_map(|p| {
                            Some((
                                reqwest::header::HeaderName::from_static(
                                    crate::auth::ON_BEHALF_HEADER,
                                ),
                                reqwest::header::HeaderValue::from_str(p).ok()?,
                            ))
                        })
                        .collect(),
                );
        let transport = StreamableHttpClientTransport::with_client(self.http.clone(), config);
        let mode = match lifecycle {
            Lifecycle::Stateless => ClientLifecycleMode::Discover {
                preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            },
            Lifecycle::Legacy => ClientLifecycleMode::Initialize,
        };
        let service = ().serve_with_lifecycle(transport, mode).await.context("connect MCP")?;
        Ok(McpSession { service })
    }
}

impl ControlClient {
    /// Connect to the fixed MCP endpoint (ADR-0031): the dispatcher gives this MCP session its own
    /// sandbox, on `workspace` if named, and releases it when the session is deleted.
    pub async fn mcp_fixed(&self, workspace: Option<&str>) -> Result<McpSession> {
        let mut uri = format!("{}/v1/mcp", self.base);
        if let Some(ws) = workspace {
            uri.push_str(&format!("?workspace={ws}"));
        }
        let mut headers = std::collections::HashMap::new();
        if let Some(person) = &self.on_behalf
            && let Ok(v) = reqwest::header::HeaderValue::from_str(person)
        {
            headers.insert(
                reqwest::header::HeaderName::from_static(crate::auth::ON_BEHALF_HEADER),
                v,
            );
        }
        let config = StreamableHttpClientTransportConfig::with_uri(uri)
            .auth_header(self.token.get()?)
            .custom_headers(headers);
        let transport = StreamableHttpClientTransport::with_client(self.http.clone(), config);
        let service =
            ().serve_with_lifecycle(transport, ClientLifecycleMode::Initialize)
                .await
                .context("connect MCP")?;
        Ok(McpSession { service })
    }
}

/// Which MCP lifecycle to use: the stateless `2026-07-28` protocol, or the older
/// `initialize` handshake that many existing clients still speak.
#[derive(Debug, Clone, Copy)]
pub enum Lifecycle {
    Stateless,
    Legacy,
}

pub struct McpSession {
    service: RunningService<RoleClient, ()>,
}

impl McpSession {
    pub async fn tools(&self) -> Result<Vec<Tool>> {
        Ok(self.service.list_all_tools().await?)
    }

    /// Call a tool; returns its text and whether it reported an error.
    pub async fn call(&self, name: &str, arguments: Value) -> Result<(String, bool)> {
        let Value::Object(arguments) = arguments else {
            bail!("arguments must be a JSON object")
        };
        let result: CallToolResult = self
            .service
            .call_tool(CallToolRequestParams::new(name.to_string()).with_arguments(arguments))
            .await?;
        let text = result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        Ok((text, result.is_error.unwrap_or(false)))
    }

    pub async fn close(self) -> Result<()> {
        self.service.cancel().await?;
        Ok(())
    }
}
