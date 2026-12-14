//! Agent sessions: a transcript for the model, an event log streamed to clients, and, while the
//! session is open, a dispatcher session (one gVisor sandbox). A user message starts a turn:
//!
//! model -> tool calls -> dispatcher (MCP) -> sandbox -> results -> model -> ... -> answer
//!
//! A turn ends with an answer, an error, or the tool-round limit.
//!
//! **Durable sessions** (ADR-0027): sessions are stored (see [`crate::store`]) and outlive their
//! sandbox. A session is *closed* when its sandbox is released: after an idle timeout, when the
//! dispatcher ended it, or when the agent loop restarted. A closed session keeps its history and is
//! listed; a new message continues it on a new sandbox (same named workspace, if it has one).
//! Deleting a session removes it for good, and so does the retention time.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use agent_protocol::{Event, EventKind, SessionCreated, SessionSummary, State, WorkspaceSummary};
use anyhow::Result;
use dispatcher::client::{ApiError, ControlClient, CreatedSession, Lifecycle};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, broadcast};

use crate::model::{Model, tools_from_mcp};
use crate::store::{Store, StoredSession};

pub const SYSTEM_PROMPT: &str = "You are an agent working inside an isolated Linux sandbox (gVisor). \
Use the tools to run commands and to work with files in /workspace. \
Run commands instead of guessing their output, and run each command the user asks for. \
When you are done, answer in a few sentences without calling a tool, and say what you observed.";

/// Added to the system prompt: what the session's egress profile lets the sandbox reach
/// (ADR-0035). `hosts` is `None` when the profile's hosts could not be read.
fn network_note(egress: &str, hosts: Option<&[String]>) -> String {
    match hosts {
        Some([]) => " The sandbox has no network access.".to_string(),
        Some(hosts) => format!(
            " The sandbox's network is limited to the egress profile \"{egress}\": commands can \
             reach only {} over https (or plain http), through the proxy they are already set up \
             to use (https_proxy, http_proxy). Every other host is refused. Install Python \
             packages into a virtual environment (python3 -m venv), not system-wide.",
            hosts.join(", ")
        ),
        None => format!(
            " The sandbox's network is limited to the egress profile \"{egress}\"; other hosts \
             are refused."
        ),
    }
}

/// Added to the system prompt when the session has a named workspace.
fn workspace_note(name: &str) -> String {
    format!(
        " /workspace is the persistent workspace \"{name}\": files you leave there are kept for the \
         next session on it, and files from earlier sessions may already be there."
    )
}

/// Characters of one tool result the model sees; the event log keeps all of it.
const MODEL_RESULT_CAP: usize = 8000;

#[derive(Clone)]
pub struct Config {
    pub max_tool_rounds: usize,
    /// Release the sandbox of sessions with no turn for this long (shorter than the dispatcher's).
    pub idle_timeout: Duration,
    /// Delete sessions (history included) not used for this long.
    pub session_retention: Duration,
    /// Characters of transcript sent to the model; older messages are left out beyond it.
    pub history_budget_chars: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_tool_rounds: 12,
            idle_timeout: Duration::from_secs(900),
            session_retention: Duration::from_secs(30 * 24 * 3600),
            history_budget_chars: 40_000,
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The sandbox side of an open session.
struct Sandbox {
    dispatcher: CreatedSession,
    tools: Vec<Value>,
}

struct Session {
    id: String,
    /// The person who started it (an authenticated service account); only they reach it.
    owner: String,
    workspace: Option<String>,
    /// Egress profile (ADR-0035), kept when the session continues on a new sandbox.
    egress: String,
    model: String,
    created_unix: u64,
    /// The dispatcher client acting for `owner`: their sandbox, their workspaces.
    control: ControlClient,
    /// `None` while closed.
    sandbox: Mutex<Option<Arc<Sandbox>>>,
    last_active: std::sync::Mutex<tokio::time::Instant>,
    log: Mutex<Log>,
    tx: broadcast::Sender<Event>,
    turn: Mutex<Option<tokio::task::JoinHandle<()>>>,
    store: Store,
}

struct Log {
    events: Vec<Event>,
    transcript: Vec<Value>,
    running: bool,
}

impl Session {
    fn touch(&self) {
        *self.last_active.lock().unwrap() = tokio::time::Instant::now();
    }

    /// Append an event, store it and broadcast it. Under the log lock, so a subscriber that read the
    /// history under the same lock gets every later event exactly once.
    async fn emit(&self, kind: EventKind) {
        let mut log = self.log.lock().await;
        let event = Event {
            seq: log.events.len() as u64 + 1,
            at_ms: now_ms(),
            kind,
        };
        self.store.event(&self.id, &event);
        log.events.push(event.clone());
        let _ = self.tx.send(event);
    }

    async fn push_transcript(&self, entry: Value) {
        let mut log = self.log.lock().await;
        self.store
            .transcript(&self.id, log.transcript.len(), &entry);
        log.transcript.push(entry);
    }

    /// Unix milliseconds of the last event (or creation).
    async fn updated_ms(&self) -> u64 {
        let log = self.log.lock().await;
        log.events
            .last()
            .map(|e| e.at_ms)
            .unwrap_or(self.created_unix * 1000)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("no such session")]
    NotFound,
    #[error("a turn is already running in this session")]
    Busy,
    #[error("{0}")]
    Upstream(String),
    /// The dispatcher refused the request (bad workspace name, workspace in use, ...): passed on
    /// with its status.
    #[error("{message}")]
    Refused { status: u16, message: String },
    /// Started with `MODEL=none` (ADR-0033): the agent loop serves MCP clients, lists and the UI,
    /// but cannot run a turn.
    #[error("no model configured: this agent loop serves MCP clients only (agent-cli mcp)")]
    NoModel,
}

fn upstream(e: anyhow::Error) -> AgentError {
    match e.downcast_ref::<ApiError>() {
        Some(api) if (400..500).contains(&api.status) => AgentError::Refused {
            status: api.status,
            message: api.message.clone(),
        },
        _ => AgentError::Upstream(format!("{e:#}")),
    }
}

#[derive(Clone)]
pub struct Agent {
    /// `None` when started without a model (ADR-0033).
    model: Option<Model>,
    control: ControlClient,
    config: Config,
    store: Store,
    sessions: Arc<RwLock<HashMap<String, Arc<Session>>>>,
}

impl Agent {
    /// An agent loop with the sessions read back from `store` (all closed).
    pub fn new(
        model: Option<Model>,
        control: ControlClient,
        config: Config,
        store: Store,
        stored: Vec<StoredSession>,
    ) -> Self {
        let mut sessions = HashMap::new();
        for s in stored {
            let (tx, _) = broadcast::channel(256);
            let session = Arc::new(Session {
                control: control.acting_for(&s.owner),
                id: s.id.clone(),
                owner: s.owner,
                workspace: s.workspace,
                egress: s.egress,
                model: s.model,
                created_unix: s.created_unix,
                sandbox: Mutex::new(None),
                last_active: std::sync::Mutex::new(tokio::time::Instant::now()),
                log: Mutex::new(Log {
                    events: s.events,
                    transcript: s.transcript,
                    running: false,
                }),
                tx,
                turn: Mutex::new(None),
                store: store.clone(),
            });
            sessions.insert(s.id, session);
        }
        if !sessions.is_empty() {
            tracing::info!(
                n = sessions.len(),
                "sessions read back from the store, closed"
            );
        }
        Self {
            model,
            control,
            config,
            store,
            sessions: Arc::new(RwLock::new(sessions)),
        }
    }

    /// The model turns run with, or `None` when the agent loop has none.
    pub fn model(&self) -> Option<&str> {
        self.model.as_ref().map(|o| o.model.as_str())
    }

    pub async fn create(
        &self,
        owner: &str,
        workspace: Option<&str>,
        egress: Option<&str>,
    ) -> Result<SessionCreated, AgentError> {
        // Refused before a sandbox is claimed: a session without a model could never run a turn.
        let model = self.model().ok_or(AgentError::NoModel)?.to_string();
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let egress = egress.unwrap_or(agent_protocol::NO_EGRESS).to_string();
        let (tx, _) = broadcast::channel(256);
        let session = Arc::new(Session {
            id: id.clone(),
            owner: owner.to_string(),
            workspace: workspace.map(str::to_string),
            egress: egress.clone(),
            model: model.clone(),
            created_unix: now_ms() / 1000,
            control: self.control.acting_for(owner),
            sandbox: Mutex::new(None),
            last_active: std::sync::Mutex::new(tokio::time::Instant::now()),
            log: Mutex::new(Log {
                events: Vec::new(),
                transcript: Vec::new(),
                running: false,
            }),
            tx,
            turn: Mutex::new(None),
            store: self.store.clone(),
        });
        // A sandbox first: if there is none to be had (or the dispatcher refuses the profile),
        // there is no session either.
        let sandbox = self.open_sandbox(&session).await?;
        let hosts = match session.control.egress_profiles().await {
            Ok(list) => list
                .into_iter()
                .find(|p| p.name == egress)
                .map(|p| p.profile.hosts),
            Err(e) => {
                tracing::warn!(session = id, "egress profiles: {e:#}");
                None
            }
        };
        let mut system = format!("{SYSTEM_PROMPT}{}", network_note(&egress, hosts.as_deref()));
        if let Some(ws) = workspace {
            system.push_str(&workspace_note(ws));
        }
        self.store.session(
            &id,
            owner,
            workspace,
            &egress,
            &session.model,
            session.created_unix,
        );
        session
            .push_transcript(json!({"role": "system", "content": system}))
            .await;
        self.announce(&session, &sandbox).await;
        self.sessions.write().await.insert(id.clone(), session);
        tracing::info!(
            session = id,
            sandbox = sandbox.dispatcher.sandbox,
            workspace,
            egress,
            "session created"
        );
        Ok(SessionCreated {
            id,
            sandbox: sandbox.dispatcher.sandbox.clone(),
            model,
            workspace: workspace.map(str::to_string),
            egress,
        })
    }

    /// Claim a sandbox for the session (on its workspace, if named) and read its tools.
    async fn open_sandbox(&self, s: &Session) -> Result<Arc<Sandbox>, AgentError> {
        let created = s
            .control
            .create_session_with(s.workspace.as_deref(), Some(&s.egress))
            .await
            .map_err(upstream)?;
        // The tools come from the dispatcher's MCP endpoint, so the loop needs no tool knowledge.
        let tools = match list_tools(&s.control, &created).await {
            Ok(tools) => tools,
            Err(e) => {
                let _ = s.control.delete_session(&created.id).await;
                return Err(AgentError::Upstream(format!("{e:#}")));
            }
        };
        let sandbox = Arc::new(Sandbox {
            dispatcher: created,
            tools,
        });
        *s.sandbox.lock().await = Some(sandbox.clone());
        Ok(sandbox)
    }

    /// The `session` event: first event of a session, and again whenever it gets a new sandbox.
    async fn announce(&self, s: &Session, sandbox: &Sandbox) {
        s.emit(EventKind::Session {
            id: s.id.clone(),
            sandbox: sandbox.dispatcher.sandbox.clone(),
            model: s.model.clone(),
            workspace: s.workspace.clone(),
            egress: Some(s.egress.clone()),
            sandbox_session: Some(sandbox.dispatcher.id.clone()),
        })
        .await;
    }

    /// The egress profiles a session may be created with (ADR-0035), as the dispatcher has them.
    pub async fn egress_profiles(
        &self,
        owner: &str,
    ) -> Result<Vec<agent_protocol::EgressProfile>, AgentError> {
        let list = self
            .control
            .acting_for(owner)
            .egress_profiles()
            .await
            .map_err(upstream)?;
        Ok(list
            .into_iter()
            .map(|p| agent_protocol::EgressProfile {
                name: p.name,
                description: p.profile.description,
                hosts: p.profile.hosts,
                byte_cap: p.profile.byte_cap,
            })
            .collect())
    }

    /// The dispatcher client acting for `owner` (the MCP front door, ADR-0031).
    pub fn dispatcher_for(&self, owner: &str) -> ControlClient {
        self.control.acting_for(owner)
    }

    pub async fn workspaces(&self, owner: &str) -> Result<Vec<WorkspaceSummary>, AgentError> {
        Ok(self
            .control
            .acting_for(owner)
            .list_workspaces()
            .await
            .map_err(upstream)?
            .into_iter()
            .map(|w| WorkspaceSummary {
                name: w.name,
                last_used_unix: w.last_used_unix,
                in_use: w.in_use,
            })
            .collect())
    }

    pub async fn delete_workspace(&self, owner: &str, name: &str) -> Result<(), AgentError> {
        self.control
            .acting_for(owner)
            .delete_workspace(name)
            .await
            .map_err(upstream)
    }

    /// Unpack an archive into the owner's workspace (step 13, ADR-0036), through the dispatcher.
    pub async fn push_files(
        &self,
        owner: &str,
        name: &str,
        archive: axum::body::Bytes,
    ) -> Result<String, AgentError> {
        self.control
            .acting_for(owner)
            .push_files(name, archive)
            .await
            .map_err(upstream)
    }

    /// Pack the owner's workspace into an archive, leaving out `exclude`.
    pub async fn pull_files(
        &self,
        owner: &str,
        name: &str,
        exclude: &[String],
    ) -> Result<(Vec<u8>, String), AgentError> {
        self.control
            .acting_for(owner)
            .pull_files(name, exclude)
            .await
            .map_err(upstream)
    }

    /// The owner's sessions, most recently used first.
    pub async fn list(&self, owner: &str) -> Vec<SessionSummary> {
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .read()
            .await
            .values()
            .filter(|s| s.owner == owner)
            .cloned()
            .collect();
        let mut out = Vec::new();
        for s in sessions {
            let sandbox = s
                .sandbox
                .lock()
                .await
                .as_ref()
                .map(|b| b.dispatcher.sandbox.clone());
            let updated = s.updated_ms().await;
            let log = s.log.lock().await;
            let title = log.events.iter().find_map(|e| match &e.kind {
                EventKind::User { text } => Some(text.chars().take(80).collect()),
                _ => None,
            });
            out.push(SessionSummary {
                id: s.id.clone(),
                sandbox: sandbox.clone().unwrap_or_default(),
                running: log.running,
                events: log.events.len() as u64,
                workspace: s.workspace.clone(),
                egress: s.egress.clone(),
                active: sandbox.is_some(),
                title,
                created_unix: s.created_unix,
                updated_unix: updated / 1000,
            });
        }
        out.sort_by(|a, b| b.updated_unix.cmp(&a.updated_unix).then(a.id.cmp(&b.id)));
        out
    }

    /// The session, if it exists and belongs to `owner`. Someone else's is reported as missing.
    async fn get(&self, id: &str, owner: &str) -> Result<Arc<Session>, AgentError> {
        self.sessions
            .read()
            .await
            .get(id)
            .filter(|s| s.owner == owner)
            .cloned()
            .ok_or(AgentError::NotFound)
    }

    /// History after `after`, and a receiver for everything that follows.
    pub async fn subscribe(
        &self,
        id: &str,
        owner: &str,
        after: u64,
    ) -> Result<(Vec<Event>, broadcast::Receiver<Event>), AgentError> {
        let session = self.get(id, owner).await?;
        let log = session.log.lock().await;
        let rx = session.tx.subscribe();
        Ok((
            log.events
                .iter()
                .filter(|e| e.seq > after)
                .cloned()
                .collect(),
            rx,
        ))
    }

    /// Start a turn with a user message. Returns at once; progress goes to the event stream. A
    /// closed session gets a new sandbox first.
    pub async fn send(&self, id: &str, owner: &str, text: String) -> Result<(), AgentError> {
        // First, so it reveals nothing about whether the session exists.
        if self.model.is_none() {
            return Err(AgentError::NoModel);
        }
        let session = self.get(id, owner).await?;
        {
            let mut log = session.log.lock().await;
            if log.running {
                return Err(AgentError::Busy);
            }
            log.running = true;
        }
        if session.sandbox.lock().await.is_none() {
            match self.open_sandbox(&session).await {
                Ok(sandbox) => {
                    tracing::info!(
                        session = id,
                        sandbox = sandbox.dispatcher.sandbox,
                        "session continued"
                    );
                    self.announce(&session, &sandbox).await;
                }
                Err(e) => {
                    session.log.lock().await.running = false;
                    return Err(e);
                }
            }
        }
        session
            .push_transcript(json!({"role": "user", "content": text}))
            .await;
        session.touch();
        session.emit(EventKind::User { text }).await;
        session
            .emit(EventKind::Status {
                state: State::Running,
            })
            .await;
        let agent = self.clone();
        let s = session.clone();
        let handle = tokio::spawn(async move {
            let outcome = agent.turn(&s).await;
            s.log.lock().await.running = false;
            s.touch();
            s.emit(EventKind::Status { state: State::Idle }).await;
            if outcome == Outcome::SandboxGone {
                agent
                    .close(&s, "the dispatcher ended this session's sandbox", false)
                    .await;
            }
        });
        *session.turn.lock().await = Some(handle);
        Ok(())
    }

    async fn turn(&self, s: &Session) -> Outcome {
        let Some(sandbox) = s.sandbox.lock().await.clone() else {
            return Outcome::SandboxGone;
        };
        let dispatcher_id = &sandbox.dispatcher.id;
        let mut rounds = 0;
        loop {
            let transcript = fit_history(
                &s.log.lock().await.transcript,
                self.config.history_budget_chars,
            );
            let Some(model) = &self.model else {
                return Outcome::Done; // unreachable: `send` refuses turns without a model
            };
            let reply = match model.chat(&transcript, &sandbox.tools).await {
                Ok(reply) => reply,
                Err(e) => {
                    s.emit(EventKind::Error {
                        message: format!("model call failed: {e:#}"),
                    })
                    .await;
                    return Outcome::Done;
                }
            };
            if reply.tool_calls.is_empty() {
                s.push_transcript(json!({"role": "assistant", "content": reply.content}))
                    .await;
                s.emit(EventKind::Assistant {
                    text: reply.content,
                })
                .await;
                return Outcome::Done;
            }
            if rounds == self.config.max_tool_rounds {
                s.emit(EventKind::Error {
                    message: format!(
                        "stopped after {rounds} tool rounds without an answer (MAX_TOOL_ROUNDS)"
                    ),
                })
                .await;
                return Outcome::Done;
            }
            rounds += 1;
            s.push_transcript(reply.message.clone()).await;

            // A fresh MCP connection per round: it reads the current (rotating) token.
            let mcp = match s
                .control
                .mcp(&sandbox.dispatcher, Lifecycle::Stateless)
                .await
            {
                Ok(mcp) => mcp,
                Err(e) => {
                    s.emit(EventKind::Error {
                        message: format!("dispatcher unavailable: {e:#}"),
                    })
                    .await;
                    // The dispatcher may have ended the session (idle, lifetime, lost sandbox).
                    return match s.control.session_exists(dispatcher_id).await {
                        Ok(false) => Outcome::SandboxGone,
                        _ => Outcome::Done,
                    };
                }
            };
            for call in reply.tool_calls {
                let call_id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
                s.emit(EventKind::ToolUse {
                    id: call_id.clone(),
                    name: call.name.clone(),
                    input: call.arguments.clone(),
                })
                .await;
                let (content, is_error) = match mcp.call(&call.name, call.arguments).await {
                    Ok(result) => result,
                    Err(e) => (format!("tool call failed: {e:#}"), true),
                };
                tracing::info!(session = s.id, tool = call.name, is_error, "tool call");
                let mut result = json!({
                    "role": "tool",
                    "tool_name": call.name,
                    "content": for_model(&content, is_error),
                });
                // The OpenAI dialect needs the call's id on its result (ADR-0039).
                if let Some(id) = &call.id {
                    result["tool_call_id"] = json!(id);
                }
                s.push_transcript(result).await;
                s.emit(EventKind::ToolResult {
                    id: call_id,
                    name: call.name,
                    content,
                    is_error,
                })
                .await;
            }
            let _ = mcp.close().await;
        }
    }

    /// Delete a session for good: its sandbox, its history.
    pub async fn delete(&self, id: &str, owner: &str) -> Result<(), AgentError> {
        let session = self.get(id, owner).await?;
        self.close(&session, "deleted by its client", true).await;
        self.forget(&session).await;
        Ok(())
    }

    async fn forget(&self, s: &Session) {
        self.sessions.write().await.remove(&s.id);
        self.store.delete(&s.id);
        tracing::info!(session = s.id, "session deleted");
    }

    /// Close a session: stop its turn (unless called from it), release its sandbox, tell
    /// subscribers. The session and its history stay.
    async fn close(&self, s: &Session, reason: &str, abort_turn: bool) {
        if abort_turn && let Some(turn) = s.turn.lock().await.take() {
            turn.abort();
            s.log.lock().await.running = false;
        }
        let Some(sandbox) = s.sandbox.lock().await.take() else {
            return;
        };
        s.emit(EventKind::Closed {
            reason: reason.to_string(),
        })
        .await;
        // 404 is fine: the dispatcher may have ended it already.
        if let Err(e) = s.control.delete_session(&sandbox.dispatcher.id).await {
            tracing::warn!(session = s.id, "releasing the dispatcher session: {e:#}");
        }
        tracing::info!(session = s.id, reason, "session closed");
    }

    /// One pass of the reaper: close idle open sessions, delete sessions past retention. Returns
    /// the sessions it closed or deleted.
    pub async fn reap_once(&self) -> Vec<String> {
        let sessions: Vec<Arc<Session>> = self.sessions.read().await.values().cloned().collect();
        let mut touched = Vec::new();
        let now = now_ms();
        for s in sessions {
            let running = s.log.lock().await.running;
            if running {
                continue;
            }
            let open = s.sandbox.lock().await.is_some();
            let idle = s.last_active.lock().unwrap().elapsed();
            if open && idle >= self.config.idle_timeout {
                self.close(&s, "idle timeout", true).await;
                touched.push(s.id.clone());
            } else if !open
                && now.saturating_sub(s.updated_ms().await)
                    >= self.config.session_retention.as_millis() as u64
            {
                self.forget(&s).await;
                touched.push(s.id.clone());
            }
        }
        touched
    }

    pub fn spawn_reaper(&self, interval: Duration) -> tokio::task::JoinHandle<()> {
        let agent = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                agent.reap_once().await;
            }
        })
    }

    /// Dispatcher sessions this client still holds at startup were opened by a previous process:
    /// the sessions here came back closed. Delete them so their sandboxes go back to the pool.
    pub async fn delete_orphaned_sessions(&self) -> Result<usize> {
        let ids = self.control.list_sessions().await?;
        for id in &ids {
            self.control.delete_session(id).await?;
        }
        Ok(ids.len())
    }
}

async fn list_tools(control: &ControlClient, session: &CreatedSession) -> Result<Vec<Value>> {
    let mcp = control.mcp(session, Lifecycle::Stateless).await?;
    let tools = mcp.tools().await;
    mcp.close().await?;
    Ok(tools_from_mcp(&tools?))
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Done,
    SandboxGone,
}

/// The part of the transcript the model gets: the system prompt, then as many of the latest
/// messages as fit in `budget` characters, starting at a user message so a tool result never
/// arrives without its call. A note says how many were left out.
fn fit_history(transcript: &[Value], budget: usize) -> Vec<Value> {
    let size = |v: &Value| v.to_string().len();
    let Some((system, rest)) = transcript.split_first() else {
        return Vec::new();
    };
    let mut used = size(system);
    let mut start = rest.len();
    for (i, m) in rest.iter().enumerate().rev() {
        used += size(m);
        if used > budget {
            break;
        }
        start = i;
    }
    // Never cut a turn in half: move forward to the next user message.
    while start < rest.len() && rest[start]["role"] != "user" {
        start += 1;
    }
    // Always keep the latest user message, even if it alone is over budget.
    if start == rest.len()
        && let Some(last_user) = rest.iter().rposition(|m| m["role"] == "user")
    {
        start = last_user;
    }
    let mut out = vec![system.clone()];
    if start > 0 {
        out.push(json!({
            "role": "system",
            "content": format!("[{start} earlier messages of this conversation are not shown]"),
        }));
    }
    out.extend_from_slice(&rest[start..]);
    out
}

/// The copy of a tool result the model sees: marked when it is an error, and cut to
/// [`MODEL_RESULT_CAP`] characters (head and tail) so one big output cannot fill the context.
fn for_model(content: &str, is_error: bool) -> String {
    let text = if content.chars().count() > MODEL_RESULT_CAP {
        let head: String = content.chars().take(MODEL_RESULT_CAP / 2).collect();
        let tail: String = content
            .chars()
            .rev()
            .take(MODEL_RESULT_CAP / 2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let cut = content.chars().count() - MODEL_RESULT_CAP;
        format!("{head}\n[... {cut} characters cut ...]\n{tail}")
    } else {
        content.to_string()
    };
    if is_error {
        format!("ERROR: {text}")
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_results_are_cut_for_the_model() {
        let long = "a".repeat(MODEL_RESULT_CAP) + &"b".repeat(100);
        let cut = for_model(&long, false);
        assert!(cut.starts_with("aaaa") && cut.ends_with("bbbb"));
        assert!(cut.contains("[... 100 characters cut ...]"));
        assert_eq!(for_model("nope", true), "ERROR: nope");
        assert_eq!(for_model("ok", false), "ok");
    }

    #[test]
    fn history_is_trimmed_from_the_oldest_turn_and_keeps_the_last_question() {
        let msg = |role: &str, n: usize| json!({"role": role, "content": "x".repeat(n)});
        let t = vec![
            msg("system", 10),
            msg("user", 100),
            msg("assistant", 100),
            msg("user", 100),
            msg("assistant", 100),
            msg("tool", 100),
            msg("user", 100),
        ];
        // Everything fits.
        assert_eq!(fit_history(&t, 10_000), t);
        // Room for about three messages: the cut moves forward to a user message.
        let fitted = fit_history(&t, 450);
        assert_eq!(fitted[0], t[0]);
        assert!(
            fitted[1]["content"]
                .as_str()
                .unwrap()
                .contains("5 earlier messages")
        );
        assert_eq!(&fitted[2..], &t[6..]);
        // Not even the last question fits: it is sent anyway.
        let fitted = fit_history(&t, 50);
        assert_eq!(fitted.last(), t.last());
        assert_eq!(fitted[0], t[0]);
    }
}
