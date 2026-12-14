//! Client for the agent loop's API.

use anyhow::{Context, Result, bail};

use crate::{
    CreateSession, EgressProfile, Event, SessionCreated, SessionSummary, UserMessage,
    WORKSPACE_SUMMARY_HEADER, WorkspaceSummary,
};

/// The caller's bearer token for the agent loop (ADR-0024).
#[derive(Debug, Clone)]
pub enum AgentToken {
    None,
    Static(String),
    /// A projected service-account token, re-read per request (the kubelet rotates it).
    File(std::path::PathBuf),
}

impl AgentToken {
    fn get(&self) -> Result<Option<String>> {
        Ok(match self {
            AgentToken::None => None,
            AgentToken::Static(t) => Some(t.clone()),
            AgentToken::File(p) => Some(
                std::fs::read_to_string(p)
                    .with_context(|| format!("read token {}", p.display()))?
                    .trim()
                    .to_string(),
            ),
        })
    }
}

#[derive(Clone)]
pub struct AgentClient {
    base: String,
    http: reqwest::Client,
    token: AgentToken,
}

impl AgentClient {
    pub fn new(base: impl Into<String>) -> Self {
        // reqwest (rustls-no-provider, unified across the workspace) needs a provider for any client.
        let _ = rustls::crypto::ring::default_provider().install_default();
        Self {
            base: base.into().trim_end_matches('/').to_string(),
            // Plain HTTP (port-forward, or in-cluster for scheduled runs). The agent-cli image is
            // `scratch`, where reqwest cannot load system roots, so trust none.
            http: reqwest::Client::builder()
                .tls_certs_only(Vec::new())
                .build()
                .expect("HTTP client"),
            token: AgentToken::None,
        }
    }

    pub fn with_token(mut self, token: AgentToken) -> Self {
        self.token = token;
        self
    }

    /// Replace the HTTP client (TLS trust, address overrides); see agent-cli.
    pub fn with_http(mut self, http: reqwest::Client) -> Self {
        self.http = http;
        self
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn request(&self, method: reqwest::Method, path: &str) -> Result<reqwest::RequestBuilder> {
        let req = self.http.request(method, format!("{}{path}", self.base));
        Ok(match self.token.get()? {
            Some(t) => req.bearer_auth(t),
            None => req,
        })
    }

    async fn check(resp: reqwest::Response, what: &str) -> Result<reqwest::Response> {
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        bail!(
            "{what}: HTTP {status}: {}",
            resp.text().await.unwrap_or_default().trim()
        )
    }

    /// Start a session; with `workspace`, on that named, persistent workspace.
    pub async fn create_session(&self, workspace: Option<&str>) -> Result<SessionCreated> {
        self.create_session_with(workspace, None).await
    }

    /// Start a session on `workspace` (if named), with egress profile `egress` (`none` if not).
    pub async fn create_session_with(
        &self,
        workspace: Option<&str>,
        egress: Option<&str>,
    ) -> Result<SessionCreated> {
        let resp = self
            .request(reqwest::Method::POST, "/v1/sessions")?
            .json(&CreateSession {
                workspace: workspace.map(str::to_string),
                egress: egress.map(str::to_string),
            })
            .send()
            .await
            .context("connect to the agent loop")?;
        Self::check(resp, "create session")
            .await?
            .json()
            .await
            .context("parse session")
    }

    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>> {
        let resp = self
            .request(reqwest::Method::GET, "/v1/sessions")?
            .send()
            .await
            .context("connect to the agent loop")?;
        Self::check(resp, "list sessions")
            .await?
            .json()
            .await
            .context("parse sessions")
    }

    /// The egress profiles a session may be created with.
    pub async fn egress_profiles(&self) -> Result<Vec<EgressProfile>> {
        let resp = self
            .request(reqwest::Method::GET, "/v1/egress-profiles")?
            .send()
            .await
            .context("connect to the agent loop")?;
        Self::check(resp, "list egress profiles")
            .await?
            .json()
            .await
            .context("parse egress profiles")
    }

    pub async fn list_workspaces(&self) -> Result<Vec<WorkspaceSummary>> {
        let resp = self
            .request(reqwest::Method::GET, "/v1/workspaces")?
            .send()
            .await
            .context("connect to the agent loop")?;
        Self::check(resp, "list workspaces")
            .await?
            .json()
            .await
            .context("parse workspaces")
    }

    pub async fn delete_workspace(&self, name: &str) -> Result<()> {
        let resp = self
            .request(reqwest::Method::DELETE, &format!("/v1/workspaces/{name}"))?
            .send()
            .await
            .context("connect to the agent loop")?;
        Self::check(resp, "delete workspace").await.map(|_| ())
    }

    /// Unpack a gzip-compressed tar into a workspace of the caller's, created if needed
    /// (step 13). Returns the sandbox's summary of what it wrote and skipped.
    pub async fn push_workspace(&self, name: &str, archive: Vec<u8>) -> Result<String> {
        let resp = self
            .request(
                reqwest::Method::PUT,
                &format!("/v1/workspaces/{name}/files"),
            )?
            .header(reqwest::header::CONTENT_TYPE, "application/gzip")
            .body(archive)
            .send()
            .await
            .context("connect to the agent loop")?;
        let body: serde_json::Value = Self::check(resp, "push")
            .await?
            .json()
            .await
            .context("parse the push result")?;
        Ok(body["summary"].as_str().unwrap_or_default().to_string())
    }

    /// A workspace of the caller's as a gzip-compressed tar, without the paths matching
    /// `exclude`; with the sandbox's summary of what it packed and skipped.
    pub async fn pull_workspace(
        &self,
        name: &str,
        exclude: &[String],
    ) -> Result<(Vec<u8>, String)> {
        let query: Vec<(&str, &str)> = exclude.iter().map(|e| ("exclude", e.as_str())).collect();
        let resp = self
            .request(
                reqwest::Method::GET,
                &format!("/v1/workspaces/{name}/files"),
            )?
            .query(&query)
            .send()
            .await
            .context("connect to the agent loop")?;
        let resp = Self::check(resp, "pull").await?;
        let summary = resp
            .headers()
            .get(WORKSPACE_SUMMARY_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = resp.bytes().await.context("read the archive")?;
        Ok((bytes.to_vec(), summary))
    }

    pub async fn send(&self, session: &str, text: &str) -> Result<()> {
        let resp = self
            .request(
                reqwest::Method::POST,
                &format!("/v1/sessions/{session}/messages"),
            )?
            .json(&UserMessage {
                text: text.to_string(),
            })
            .send()
            .await?;
        Self::check(resp, "send message").await.map(|_| ())
    }

    pub async fn delete_session(&self, session: &str) -> Result<()> {
        let resp = self
            .request(reqwest::Method::DELETE, &format!("/v1/sessions/{session}"))?
            .send()
            .await?;
        Self::check(resp, "delete session").await.map(|_| ())
    }

    /// Open the session's event stream (history after `after`, then live).
    pub async fn events(&self, session: &str, after: u64) -> Result<EventStream> {
        let resp = self
            .request(
                reqwest::Method::GET,
                &format!("/v1/sessions/{session}/events?after={after}"),
            )?
            .header("accept", "text/event-stream")
            .send()
            .await?;
        Ok(EventStream {
            resp: Self::check(resp, "open events").await?,
            buf: String::new(),
        })
    }
}

/// Server-sent events, decoded into [`Event`]s.
pub struct EventStream {
    resp: reqwest::Response,
    buf: String,
}

impl EventStream {
    /// The next event, or `None` when the stream ends.
    pub async fn next(&mut self) -> Result<Option<Event>> {
        loop {
            // An SSE message ends with a blank line; only `data:` lines matter here (comments are
            // keep-alives).
            if let Some(end) = self.buf.find("\n\n") {
                let message: String = self.buf.drain(..end + 2).collect();
                let data: Vec<&str> = message
                    .lines()
                    .filter_map(|l| l.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect();
                if data.is_empty() {
                    continue;
                }
                return Ok(Some(
                    serde_json::from_str(&data.join("\n")).context("parse event")?,
                ));
            }
            match self.resp.chunk().await? {
                Some(bytes) => self
                    .buf
                    .push_str(&String::from_utf8_lossy(&bytes).replace("\r\n", "\n")),
                None => return Ok(None),
            }
        }
    }

    /// Like [`Self::next`], giving up after `timeout`.
    pub async fn next_within(&mut self, timeout: std::time::Duration) -> Result<Option<Event>> {
        tokio::time::timeout(timeout, self.next())
            .await
            .context("no event in time")?
    }
}
