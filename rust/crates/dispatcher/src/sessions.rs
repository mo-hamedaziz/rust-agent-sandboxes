//! Sessions and their tool-call queues, in memory.
//!
//! A session owns one sandbox pod. Tool calls for the session wait in its queue until that pod's
//! relay long-polls for them; the caller waits for the matching result. The pod is identified by
//! the token it presents (TokenReview pod-name claim), so a sandbox can only ever receive its own
//! session's calls and answer its own session's calls.
//!
//! A reaper ends sessions that are idle too long, that reach their maximum lifetime, or whose
//! sandbox is gone (claim deleted, or not ready on two checks in a row, e.g. after an eviction).
//! A session also ends when its pod shows up with a different UID: the sandbox controller recreated
//! the pod under the same name, and the session's workspace went with the old one.
//!
//! A session may use a named workspace (ADR-0021): a volume that outlives it. One session at a time
//! per workspace; the reaper deletes workspaces unused for the retention time.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use sandbox_protocol::{BASH_DEFAULT_TIMEOUT_SECS, Tool, ToolCall, ToolResult};
use serde::Serialize;
use tokio::sync::{Mutex, Notify, RwLock, mpsc, oneshot};
use tokio::time::Instant;

use crate::sandboxes::{Sandboxes, WorkspaceError, WorkspaceInfo, validate_workspace_name};

/// Extra time a sandbox gets on top of a tool's own timeout, for the long-poll pickup and the trip.
const DELIVERY_SLACK: Duration = Duration::from_secs(30);
/// How long non-bash tools may take, end to end.
const FILE_TOOL_TIMEOUT: Duration = Duration::from_secs(60);
const REPLACED: &str = "sandbox replaced: its pod was recreated and the workspace is gone";
/// Consecutive failed health checks before a session's sandbox counts as lost.
const LOST_AFTER_CHECKS: u32 = 2;

/// Who a request is for. A client acting as itself (`delegated: false`) reaches every session it
/// created, including those it created for people; acting for a person, only that person's.
#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    /// The person (or client) sessions and workspaces belong to.
    pub owner: String,
    /// The authenticated client that made the request.
    pub client: String,
    pub delegated: bool,
}

impl Principal {
    pub fn on_behalf(client: &str, person: &str) -> Self {
        Self {
            owner: person.to_string(),
            client: client.to_string(),
            delegated: true,
        }
    }
}

impl From<&str> for Principal {
    fn from(client: &str) -> Self {
        Self {
            owner: client.to_string(),
            client: client.to_string(),
            delegated: false,
        }
    }
}

impl From<&String> for Principal {
    fn from(client: &String) -> Self {
        client.as_str().into()
    }
}

impl From<&Principal> for Principal {
    fn from(p: &Principal) -> Self {
        p.clone()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_sessions: usize,
    /// End a session after this long without tool calls (calls in flight keep it alive).
    pub idle_timeout: Duration,
    /// End a session this long after it was created, busy or not.
    pub max_lifetime: Duration,
    /// Delete named workspaces no session has used for this long.
    pub workspace_retention: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_sessions: 4,
            idle_timeout: Duration::from_secs(30 * 60),
            max_lifetime: Duration::from_secs(2 * 60 * 60),
            workspace_retention: Duration::from_secs(7 * 24 * 60 * 60),
        }
    }
}

struct Session {
    id: String,
    owner: String,
    client: String,
    pod: String,
    claim: String,
    workspace: Option<String>,
    /// Egress profile name (ADR-0035).
    egress: String,
    created: SystemTime,
    started: Instant,
    last_active: std::sync::Mutex<Instant>,
    in_flight: AtomicUsize,
    failed_checks: AtomicU32,
    /// UID of the pod first seen polling for this session.
    pod_uid: std::sync::Mutex<Option<String>>,
    queue_tx: mpsc::UnboundedSender<ToolCall>,
    queue_rx: Mutex<mpsc::UnboundedReceiver<ToolCall>>,
    pending: Mutex<HashMap<String, oneshot::Sender<ToolResult>>>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    pub sandbox: String,
    pub owner: String,
    pub created_unix: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Egress profile (ADR-0035): what the session may reach through the egress proxy.
    pub egress: String,
}

impl Session {
    fn reachable_by(&self, p: &Principal) -> bool {
        self.client == p.client && (!p.delegated || self.owner == p.owner)
    }

    fn info(&self) -> SessionInfo {
        SessionInfo {
            id: self.id.clone(),
            sandbox: self.pod.clone(),
            owner: self.owner.clone(),
            created_unix: self
                .created
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            workspace: self.workspace.clone(),
            egress: self.egress.clone(),
        }
    }

    fn touch(&self) {
        *self.last_active.lock().unwrap() = Instant::now();
    }

    /// Remember the first pod UID seen; false if a different one shows up later.
    fn same_pod(&self, uid: Option<&str>) -> bool {
        let Some(uid) = uid else { return true };
        let mut bound = self.pod_uid.lock().unwrap();
        match bound.as_deref() {
            None => {
                *bound = Some(uid.to_string());
                true
            }
            Some(known) => known == uid,
        }
    }

    fn idle_for(&self) -> Duration {
        self.last_active.lock().unwrap().elapsed()
    }
}

/// Counts a call as in flight for as long as it lives.
struct InFlight<'a>(&'a Session);

impl<'a> InFlight<'a> {
    fn start(s: &'a Session) -> Self {
        s.in_flight.fetch_add(1, Ordering::SeqCst);
        s.touch();
        Self(s)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SessionError {
    #[error("no such session")]
    NotFound,
    #[error("session belongs to another client")]
    NotOwner,
    #[error("session limit reached ({0})")]
    Limit(usize),
    #[error("could not get a sandbox: {0}")]
    Sandbox(String),
    #[error("{0}")]
    InvalidWorkspace(String),
    #[error("workspace {0} is in use by another session")]
    WorkspaceBusy(String),
    #[error("no such workspace")]
    WorkspaceNotFound,
    #[error("workspace {0} belongs to another client")]
    WorkspaceNotOwner(String),
    #[error("workspace {0} is being deleted")]
    WorkspaceDeleting(String),
    #[error("workspace store unavailable: {0}")]
    WorkspaceStore(String),
}

#[derive(Clone)]
pub struct Sessions {
    inner: Arc<Inner>,
}

struct Inner {
    sandboxes: Sandboxes,
    limits: Limits,
    by_id: RwLock<HashMap<String, Arc<Session>>>,
    by_pod: RwLock<HashMap<String, Arc<Session>>>,
    /// Workspaces held by a session, or being created or deleted. Taken before the claim, so two
    /// requests for one workspace cannot both get past the check.
    busy: std::sync::Mutex<HashSet<String>>,
    /// Woken whenever a session is created, so a relay already long-polling as an idle warm
    /// sandbox picks up its new session at once instead of after its wait runs out.
    bound: Notify,
    /// One workspace push or pull at a time: each holds an archive of up to 8 MiB, twice, in
    /// this process's memory (ADR-0036).
    transfers: tokio::sync::Semaphore,
}

impl Sessions {
    pub fn new(sandboxes: Sandboxes, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                sandboxes,
                limits,
                by_id: RwLock::default(),
                by_pod: RwLock::default(),
                busy: std::sync::Mutex::default(),
                bound: Notify::new(),
                transfers: tokio::sync::Semaphore::new(1),
            }),
        }
    }

    pub fn sandboxes(&self) -> &Sandboxes {
        &self.inner.sandboxes
    }

    /// Start a session: a sandbox from the warm pool, or with `workspace`, a sandbox on that named
    /// workspace's volume (created on first use, then reused by later sessions).
    pub async fn create(
        &self,
        who: impl Into<Principal>,
        workspace: Option<&str>,
        egress: &str,
    ) -> Result<SessionInfo, SessionError> {
        let who: Principal = who.into();
        let max = self.inner.limits.max_sessions;
        if self.inner.by_id.read().await.len() >= max {
            return Err(SessionError::Limit(max));
        }
        let Some(ws) = workspace else {
            return self.start(&who, None, egress).await;
        };
        validate_workspace_name(ws).map_err(SessionError::InvalidWorkspace)?;
        if !self.inner.busy.lock().unwrap().insert(ws.to_string()) {
            return Err(SessionError::WorkspaceBusy(ws.to_string()));
        }
        let started = match self.inner.sandboxes.ensure_workspace(ws, &who.owner).await {
            Ok(()) => self.start(&who, Some(ws), egress).await,
            Err(e) => Err(match e.downcast_ref::<WorkspaceError>() {
                Some(WorkspaceError::NotOwner) => SessionError::WorkspaceNotOwner(ws.to_string()),
                Some(WorkspaceError::Deleting) => SessionError::WorkspaceDeleting(ws.to_string()),
                None => SessionError::WorkspaceStore(format!("{e:#}")),
            }),
        };
        if started.is_err() {
            self.inner.busy.lock().unwrap().remove(ws);
        }
        started
    }

    async fn start(
        &self,
        who: &Principal,
        workspace: Option<&str>,
        egress: &str,
    ) -> Result<SessionInfo, SessionError> {
        let owner = who.owner.as_str();
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let claimed = self
            .inner
            .sandboxes
            .claim(&id, self.inner.limits.max_lifetime, workspace)
            .await
            .map_err(|e| SessionError::Sandbox(format!("{e:#}")))?;
        let pod = claimed.pod;
        let (queue_tx, queue_rx) = mpsc::unbounded_channel();
        let session = Arc::new(Session {
            id: id.clone(),
            owner: owner.to_string(),
            client: who.client.clone(),
            pod: pod.clone(),
            claim: claimed.claim,
            workspace: workspace.map(str::to_string),
            egress: egress.to_string(),
            created: SystemTime::now(),
            started: Instant::now(),
            last_active: std::sync::Mutex::new(Instant::now()),
            in_flight: AtomicUsize::new(0),
            failed_checks: AtomicU32::new(0),
            pod_uid: std::sync::Mutex::new(None),
            queue_tx,
            queue_rx: Mutex::new(queue_rx),
            pending: Mutex::default(),
        });
        self.inner
            .by_id
            .write()
            .await
            .insert(id.clone(), session.clone());
        self.inner
            .by_pod
            .write()
            .await
            .insert(pod.clone(), session.clone());
        self.inner.bound.notify_waiters();
        tracing::info!(
            session = id,
            sandbox = pod,
            owner,
            workspace,
            egress,
            "session created"
        );
        Ok(session.info())
    }

    pub async fn list(&self, who: impl Into<Principal>) -> Vec<SessionInfo> {
        let who: Principal = who.into();
        let mut out: Vec<_> = self
            .inner
            .by_id
            .read()
            .await
            .values()
            .filter(|s| s.reachable_by(&who))
            .map(|s| s.info())
            .collect();
        out.sort_by_key(|s| s.created_unix);
        out
    }

    async fn owned(&self, id: &str, who: &Principal) -> Result<Arc<Session>, SessionError> {
        let session = self
            .inner
            .by_id
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or(SessionError::NotFound)?;
        if !session.reachable_by(who) {
            return Err(SessionError::NotOwner);
        }
        Ok(session)
    }

    pub async fn get(
        &self,
        id: &str,
        who: impl Into<Principal>,
    ) -> Result<SessionInfo, SessionError> {
        Ok(self.owned(id, &who.into()).await?.info())
    }

    /// End a session at its owner's request.
    pub async fn delete(&self, id: &str, who: impl Into<Principal>) -> Result<(), SessionError> {
        self.owned(id, &who.into()).await?;
        self.end(id, "deleted by its client").await;
        Ok(())
    }

    /// Forget a session (pending calls fail at once) and release its sandbox.
    async fn end(&self, id: &str, reason: &str) {
        let Some(session) = self.inner.by_id.write().await.remove(id) else {
            return;
        };
        self.inner.by_pod.write().await.remove(&session.pod);
        session.pending.lock().await.clear();
        // A workspace volume must be taken back from the claim first, or it is deleted with it.
        let mut reclaimed = true;
        if let Some(ws) = &session.workspace {
            reclaimed = false;
            for attempt in 1..=3 {
                match self.inner.sandboxes.reclaim_workspace(ws).await {
                    Ok(()) => {
                        reclaimed = true;
                        break;
                    }
                    Err(e) => {
                        tracing::warn!(
                            session = id,
                            workspace = ws,
                            attempt,
                            "reclaiming workspace: {e:#}"
                        );
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                }
            }
        }
        if !reclaimed {
            // Keeping the claim keeps the data for now. The next dispatcher start reclaims before
            // deleting; if the claim reaches its shutdown time first, the volume goes with it.
            tracing::error!(
                session = id,
                claim = session.claim,
                "claim kept: its workspace could not be taken back"
            );
        } else if let Err(e) = self.inner.sandboxes.release(&session.claim).await {
            tracing::error!(session = id, "releasing sandbox failed: {e:#}");
        }
        if let Some(ws) = &session.workspace {
            if let Err(e) = self.inner.sandboxes.touch_workspace(ws).await {
                tracing::warn!(session = id, workspace = ws, "recording last use: {e:#}");
            }
            self.inner.busy.lock().unwrap().remove(ws);
        }
        tracing::info!(
            session = id,
            sandbox = session.pod,
            workspace = session.workspace,
            reason,
            "session ended"
        );
    }

    /// One pass of the reaper. Returns the sessions it ended, with the reason.
    pub async fn reap_once(&self) -> Vec<(String, &'static str)> {
        let limits = self.inner.limits;
        let sessions: Vec<Arc<Session>> = self.inner.by_id.read().await.values().cloned().collect();
        let mut ended = Vec::new();
        for s in sessions {
            let reason = if s.started.elapsed() >= limits.max_lifetime {
                Some("maximum lifetime reached")
            } else if s.in_flight.load(Ordering::SeqCst) == 0 && s.idle_for() >= limits.idle_timeout
            {
                Some("idle timeout")
            } else {
                match self.inner.sandboxes.alive(&s.claim).await {
                    Ok(true) => {
                        s.failed_checks.store(0, Ordering::SeqCst);
                        None
                    }
                    Ok(false) => {
                        let n = s.failed_checks.fetch_add(1, Ordering::SeqCst) + 1;
                        (n >= LOST_AFTER_CHECKS).then_some("sandbox lost")
                    }
                    // An API hiccup is not evidence that the sandbox is gone.
                    Err(e) => {
                        tracing::warn!(session = s.id, "sandbox health check failed: {e:#}");
                        None
                    }
                }
            };
            if let Some(reason) = reason {
                self.end(&s.id, reason).await;
                ended.push((s.id.clone(), reason));
            }
        }
        ended
    }

    /// Workspaces of `owner`, marked when a session holds them.
    pub async fn workspaces(
        &self,
        who: impl Into<Principal>,
    ) -> Result<Vec<WorkspaceInfo>, SessionError> {
        let owner = who.into().owner;
        let all = self
            .inner
            .sandboxes
            .workspaces()
            .await
            .map_err(|e| SessionError::WorkspaceStore(format!("{e:#}")))?;
        let busy = self.inner.busy.lock().unwrap().clone();
        Ok(all
            .into_iter()
            .filter(|w| w.owner == owner)
            .map(|w| WorkspaceInfo {
                in_use: busy.contains(&w.name),
                ..w
            })
            .collect())
    }

    /// Delete a workspace and its files. Refused while a session holds it.
    pub async fn delete_workspace(
        &self,
        name: &str,
        who: impl Into<Principal>,
    ) -> Result<(), SessionError> {
        let who: Principal = who.into();
        let owner = who.owner.as_str();
        let found = self
            .workspaces(&who)
            .await?
            .into_iter()
            .any(|w| w.name == name);
        if !found {
            return Err(SessionError::WorkspaceNotFound);
        }
        if !self.inner.busy.lock().unwrap().insert(name.to_string()) {
            return Err(SessionError::WorkspaceBusy(name.to_string()));
        }
        let deleted = self.inner.sandboxes.delete_workspace(name).await;
        self.inner.busy.lock().unwrap().remove(name);
        deleted.map_err(|e| SessionError::WorkspaceStore(format!("{e:#}")))?;
        tracing::info!(workspace = name, owner, "workspace deleted by its client");
        Ok(())
    }

    /// One retention pass: delete workspaces that no session holds and that were last used longer
    /// than the retention time ago. Returns their names.
    pub async fn reap_workspaces_once(&self) -> Vec<String> {
        let retention = self.inner.limits.workspace_retention;
        let all = match self.inner.sandboxes.workspaces().await {
            Ok(all) => all,
            Err(e) => {
                tracing::warn!("workspace retention: listing failed: {e:#}");
                return Vec::new();
            }
        };
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut deleted = Vec::new();
        for w in all {
            // No timestamp: written by hand or half-created; count it as used now, not as ancient.
            let Some(last) = w.last_used_unix else {
                continue;
            };
            if now.saturating_sub(last) < retention.as_secs() {
                continue;
            }
            if !self.inner.busy.lock().unwrap().insert(w.name.clone()) {
                continue;
            }
            let result = self.inner.sandboxes.delete_workspace(&w.name).await;
            self.inner.busy.lock().unwrap().remove(&w.name);
            match result {
                Ok(()) => {
                    tracing::info!(
                        workspace = w.name,
                        unused_secs = now.saturating_sub(last),
                        "workspace deleted: retention time reached"
                    );
                    deleted.push(w.name);
                }
                Err(e) => tracing::warn!(workspace = w.name, "workspace retention: {e:#}"),
            }
        }
        deleted
    }

    /// Run the reaper forever, every `interval`.
    pub fn spawn_reaper(&self, interval: Duration) -> tokio::task::JoinHandle<()> {
        let sessions = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                sessions.reap_once().await;
                sessions.reap_workspaces_once().await;
            }
        })
    }

    /// Push an archive into a workspace, or pull one out (step 13, ADR-0036): a short session on
    /// the workspace, with no network, that runs one internal tool and ends. A push creates the
    /// workspace if needed; a pull needs it to exist and to be the caller's.
    pub async fn transfer(
        &self,
        who: impl Into<Principal>,
        workspace: &str,
        tool: Tool,
    ) -> Result<ToolResult, SessionError> {
        let who: Principal = who.into();
        validate_workspace_name(workspace).map_err(SessionError::InvalidWorkspace)?;
        if matches!(tool, Tool::WorkspacePack(_)) {
            let found = self
                .workspaces(&who)
                .await?
                .into_iter()
                .any(|w| w.name == workspace);
            if !found {
                return Err(SessionError::WorkspaceNotFound);
            }
        }
        let _one = self.inner.transfers.acquire().await.expect("never closed");
        let session = self
            .create(&who, Some(workspace), crate::profiles::NONE)
            .await?;
        let kind = tool.name();
        let result = self.call(&session.id, &who, tool).await;
        if let Err(e) = self.delete(&session.id, &who).await {
            tracing::warn!(session = session.id, "ending the transfer session: {e}");
        }
        if let Ok(r) = &result {
            tracing::info!(
                workspace,
                owner = who.owner,
                tool = kind,
                is_error = r.is_error,
                "workspace transfer"
            );
        }
        result
    }

    /// Run a tool in the session's sandbox and wait for the result.
    pub async fn call(
        &self,
        id: &str,
        who: impl Into<Principal>,
        tool: Tool,
    ) -> Result<ToolResult, SessionError> {
        let session = self.owned(id, &who.into()).await?;
        let _in_flight = InFlight::start(&session);
        let timeout = match &tool {
            Tool::Bash(input) => {
                Duration::from_secs(input.timeout_secs.unwrap_or(BASH_DEFAULT_TIMEOUT_SECS))
            }
            Tool::WorkspaceUnpack(_) | Tool::WorkspacePack(_) => {
                Duration::from_secs(sandbox_protocol::ARCHIVE_TOOL_TIMEOUT_SECS)
            }
            _ => FILE_TOOL_TIMEOUT,
        } + DELIVERY_SLACK;
        let call_id = uuid::Uuid::new_v4().simple().to_string();
        let (tx, rx) = oneshot::channel();
        session.pending.lock().await.insert(call_id.clone(), tx);
        let tool_name = tool.name();
        // The receiver lives in the session, so sending only fails if the session is gone.
        let _ = session.queue_tx.send(ToolCall {
            id: call_id.clone(),
            call: tool,
        });
        tracing::info!(
            session = id,
            call = call_id,
            tool = tool_name,
            "tool call queued"
        );

        let result = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => ToolResult::error(
                &call_id,
                "the session was closed before the sandbox answered",
            ),
            Err(_) => {
                session.pending.lock().await.remove(&call_id);
                ToolResult::error(
                    &call_id,
                    format!("the sandbox did not answer within {}s", timeout.as_secs()),
                )
            }
        };
        Ok(result)
    }

    /// Long-poll from a sandbox pod: the next tool call of the session bound to `pod`, or `None`
    /// when nothing arrived within `wait`. Idle warm sandboxes (no session yet) just wait.
    pub async fn next_for_pod(
        &self,
        pod: &str,
        uid: Option<&str>,
        wait: Duration,
    ) -> Option<ToolCall> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            // Register for the wake-up before checking, so a session created in between is not missed.
            let bound = self.inner.bound.notified();
            tokio::pin!(bound);
            bound.as_mut().enable();
            let session = self.inner.by_pod.read().await.get(pod).cloned();
            match session {
                Some(session) => {
                    if !session.same_pod(uid) {
                        self.end(&session.id, REPLACED).await;
                        return None;
                    }
                    let mut rx = session.queue_rx.lock().await;
                    return tokio::time::timeout_at(deadline, rx.recv())
                        .await
                        .ok()
                        .flatten();
                }
                None => {
                    if tokio::time::timeout_at(deadline, bound).await.is_err() {
                        return None;
                    }
                }
            }
        }
    }

    /// The session bound to a sandbox pod, for the egress proxy (ADR-0034). `None` for a warm
    /// sandbox without a session, and for a pod other than the one the session first saw (same
    /// name, new UID). Read-only: unlike the relay's calls, it binds no UID and ends nothing.
    pub async fn bound_to(&self, pod: &str, uid: &str) -> Option<SessionInfo> {
        let session = self.inner.by_pod.read().await.get(pod).cloned()?;
        let known = session.pod_uid.lock().unwrap().clone();
        match known {
            Some(known) if known != uid => None,
            _ => Some(session.info()),
        }
    }

    /// A result posted by a sandbox pod. Accepted only for a pending call of the session bound to
    /// that pod; returns false otherwise.
    pub async fn deliver(&self, pod: &str, uid: Option<&str>, result: ToolResult) -> bool {
        let Some(session) = self.inner.by_pod.read().await.get(pod).cloned() else {
            return false;
        };
        if !session.same_pod(uid) {
            self.end(&session.id, REPLACED).await;
            return false;
        }
        let Some(tx) = session.pending.lock().await.remove(&result.id) else {
            return false;
        };
        tracing::info!(
            session = session.id,
            call = result.id,
            is_error = result.is_error,
            "tool result"
        );
        tx.send(result).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use sandbox_protocol::BashInput;

    use super::*;

    fn sessions_with(limits: Limits) -> (Sessions, Sandboxes) {
        let sandboxes = Sandboxes::fake();
        (Sessions::new(sandboxes.clone(), limits), sandboxes)
    }

    fn sessions() -> Sessions {
        sessions_with(Limits::default()).0
    }

    fn bash(cmd: &str) -> Tool {
        Tool::Bash(BashInput {
            command: cmd.into(),
            timeout_secs: Some(1),
        })
    }

    #[tokio::test]
    async fn a_sandbox_only_gets_and_answers_its_own_sessions_calls() {
        let s = sessions();
        let a = s.create("loop", None, "none").await.unwrap();
        let b = s.create("loop", None, "none").await.unwrap();
        assert_eq!(
            (a.sandbox.as_str(), b.sandbox.as_str()),
            ("fake-0", "fake-1")
        );

        let s2 = s.clone();
        let a_id = a.id.clone();
        let pending =
            tokio::spawn(async move { s2.call(&a_id, "loop", bash("echo a")).await.unwrap() });

        // b's sandbox sees nothing of a's call.
        assert!(
            s.next_for_pod("fake-1", None, Duration::from_millis(100))
                .await
                .is_none()
        );
        let call = s
            .next_for_pod("fake-0", None, Duration::from_secs(1))
            .await
            .expect("a's sandbox gets a's call");

        // b's sandbox cannot answer it, even knowing the call id; a's sandbox can.
        assert!(
            !s.deliver("fake-1", None, ToolResult::ok(&call.id, "forged"))
                .await
        );
        assert!(
            s.deliver("fake-0", None, ToolResult::ok(&call.id, "real"))
                .await
        );
        assert_eq!(pending.await.unwrap().content, "real");
        // A result is accepted once.
        assert!(
            !s.deliver("fake-0", None, ToolResult::ok(&call.id, "again"))
                .await
        );
    }

    #[tokio::test]
    async fn limits_ownership_and_close() {
        let s = sessions();
        let a = s.create("loop", None, "none").await.unwrap();
        assert_eq!(s.get(&a.id, "other").await, Err(SessionError::NotOwner));
        for _ in 0..3 {
            s.create("loop", None, "none").await.unwrap();
        }
        assert_eq!(
            s.create("loop", None, "none").await,
            Err(SessionError::Limit(4))
        );

        // Closing a session fails its pending calls at once.
        let s2 = s.clone();
        let a_id = a.id.clone();
        let pending =
            tokio::spawn(async move { s2.call(&a_id, "loop", bash("sleep 1")).await.unwrap() });
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.delete(&a.id, "loop").await.unwrap();
        let result = pending.await.unwrap();
        assert!(
            result.is_error && result.content.contains("closed"),
            "{}",
            result.content
        );
        assert_eq!(s.get(&a.id, "loop").await, Err(SessionError::NotFound));
    }

    #[tokio::test]
    async fn the_reaper_ends_idle_sessions_but_not_busy_ones() {
        let (s, _) = sessions_with(Limits {
            idle_timeout: Duration::from_millis(200),
            ..Limits::default()
        });
        let idle = s.create("loop", None, "none").await.unwrap();
        let busy = s.create("loop", None, "none").await.unwrap();
        // A call in flight on `busy` (nobody answers it) keeps it alive past the idle timeout.
        let s2 = s.clone();
        let busy_id = busy.id.clone();
        tokio::spawn(async move { s2.call(&busy_id, "loop", bash("sleep 30")).await });
        tokio::time::sleep(Duration::from_millis(300)).await;

        let ended = s.reap_once().await;
        assert_eq!(ended, vec![(idle.id.clone(), "idle timeout")]);
        assert_eq!(s.get(&idle.id, "loop").await, Err(SessionError::NotFound));
        assert!(s.get(&busy.id, "loop").await.is_ok());
    }

    #[tokio::test]
    async fn the_reaper_ends_sessions_at_their_maximum_lifetime() {
        let (s, _) = sessions_with(Limits {
            max_lifetime: Duration::from_millis(100),
            ..Limits::default()
        });
        let a = s.create("loop", None, "none").await.unwrap();
        assert!(s.reap_once().await.is_empty());
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            s.reap_once().await,
            vec![(a.id, "maximum lifetime reached")]
        );
    }

    #[tokio::test]
    async fn the_reaper_ends_sessions_whose_sandbox_is_gone_after_two_checks() {
        let (s, sandboxes) = sessions_with(Limits::default());
        let a = s.create("loop", None, "none").await.unwrap();
        let b = s.create("loop", None, "none").await.unwrap();
        sandboxes.kill_fake(&a.sandbox);
        // One failed check could be a restart in progress: not yet.
        assert!(s.reap_once().await.is_empty());
        assert_eq!(s.reap_once().await, vec![(a.id, "sandbox lost")]);
        assert!(s.get(&b.id, "loop").await.is_ok());
    }

    #[tokio::test]
    async fn a_session_ends_when_its_pod_is_recreated_under_the_same_name() {
        let s = sessions();
        let a = s.create("loop", None, "none").await.unwrap();
        // First poll binds the pod UID; the same UID keeps working.
        assert!(
            s.next_for_pod(&a.sandbox, Some("uid-1"), Duration::from_millis(10))
                .await
                .is_none()
        );
        assert!(s.get(&a.id, "loop").await.is_ok());
        assert!(
            s.next_for_pod(&a.sandbox, Some("uid-1"), Duration::from_millis(10))
                .await
                .is_none()
        );
        assert!(s.get(&a.id, "loop").await.is_ok());
        // A new pod with the same name (new UID) ends the session.
        assert!(
            s.next_for_pod(&a.sandbox, Some("uid-2"), Duration::from_millis(10))
                .await
                .is_none()
        );
        assert_eq!(s.get(&a.id, "loop").await, Err(SessionError::NotFound));
    }

    #[tokio::test]
    async fn a_workspace_outlives_its_session_and_holds_one_session_at_a_time() {
        let (s, sandboxes) = sessions_with(Limits::default());
        let a = s.create("loop", Some("proj"), "none").await.unwrap();
        assert_eq!(a.workspace.as_deref(), Some("proj"));
        // A second session on a busy workspace is refused; another workspace is not.
        assert_eq!(
            s.create("loop", Some("proj"), "none").await,
            Err(SessionError::WorkspaceBusy("proj".into()))
        );
        let other = s.create("loop", Some("other"), "none").await.unwrap();
        // Unnamed sessions stay ephemeral and do not touch workspaces.
        let eph = s.create("loop", None, "none").await.unwrap();
        assert_eq!(eph.workspace, None);

        let listed = s.workspaces("loop").await.unwrap();
        let names: Vec<_> = listed.iter().map(|w| (w.name.as_str(), w.in_use)).collect();
        assert_eq!(names, [("other", true), ("proj", true)]);
        // Deleting a workspace in use is refused.
        assert_eq!(
            s.delete_workspace("proj", "loop").await,
            Err(SessionError::WorkspaceBusy("proj".into()))
        );

        // The session ends; the workspace stays and can be used again.
        s.delete(&a.id, "loop").await.unwrap();
        assert!(!sandboxes.alive("ws-proj").await.unwrap());
        let listed = s.workspaces("loop").await.unwrap();
        assert!(listed.iter().any(|w| w.name == "proj" && !w.in_use));
        let again = s.create("loop", Some("proj"), "none").await.unwrap();
        assert_ne!(again.id, a.id);
        s.delete(&again.id, "loop").await.unwrap();
        s.delete(&other.id, "loop").await.unwrap();

        s.delete_workspace("proj", "loop").await.unwrap();
        assert_eq!(
            s.delete_workspace("proj", "loop").await,
            Err(SessionError::WorkspaceNotFound)
        );
    }

    #[tokio::test]
    async fn workspaces_belong_to_their_client_and_need_valid_names() {
        let s = sessions();
        let a = s.create("loop", Some("mine"), "none").await.unwrap();
        s.delete(&a.id, "loop").await.unwrap();
        assert_eq!(
            s.create("intruder", Some("mine"), "none").await,
            Err(SessionError::WorkspaceNotOwner("mine".into()))
        );
        assert!(s.workspaces("intruder").await.unwrap().is_empty());
        assert_eq!(
            s.delete_workspace("mine", "intruder").await,
            Err(SessionError::WorkspaceNotFound)
        );
        assert!(matches!(
            s.create("loop", Some("Bad_Name"), "none").await,
            Err(SessionError::InvalidWorkspace(_))
        ));
        // A refused request does not leave the workspace marked busy.
        let b = s.create("loop", Some("mine"), "none").await.unwrap();
        s.delete(&b.id, "loop").await.unwrap();
    }

    #[tokio::test]
    async fn retention_deletes_unused_workspaces_only() {
        let (s, sandboxes) = sessions_with(Limits {
            workspace_retention: Duration::from_secs(3600),
            ..Limits::default()
        });
        for ws in ["old", "recent", "busy"] {
            let x = s.create("loop", Some(ws), "none").await.unwrap();
            if ws != "busy" {
                s.delete(&x.id, "loop").await.unwrap();
            }
        }
        sandboxes.age_fake_workspace("old", Duration::from_secs(7200));
        sandboxes.age_fake_workspace("busy", Duration::from_secs(7200));
        sandboxes.age_fake_workspace("recent", Duration::from_secs(60));
        assert_eq!(s.reap_workspaces_once().await, ["old"]);
        let left: Vec<_> = s
            .workspaces("loop")
            .await
            .unwrap()
            .into_iter()
            .map(|w| w.name)
            .collect();
        assert_eq!(left, ["busy", "recent"]);
    }

    #[tokio::test]
    async fn a_delegating_client_acts_for_people_who_stay_apart() {
        let s = sessions();
        let ada = Principal::on_behalf("loop", "ada");
        let bob = Principal::on_behalf("loop", "bob");
        let a = s.create(&ada, Some("notes"), "none").await.unwrap();
        assert_eq!(a.owner, "ada");
        // Bob, through the same client, can neither see nor use Ada's session or workspace.
        assert!(s.list(&bob).await.is_empty());
        assert_eq!(s.get(&a.id, &bob).await, Err(SessionError::NotOwner));
        assert!(s.workspaces(&bob).await.unwrap().is_empty());
        assert_eq!(
            s.create(&bob, Some("notes"), "none").await,
            Err(SessionError::WorkspaceBusy("notes".into()))
        );
        s.delete(&a.id, &ada).await.unwrap();
        assert_eq!(
            s.create(&bob, Some("notes"), "none").await,
            Err(SessionError::WorkspaceNotOwner("notes".into()))
        );
        // The client acting as itself reaches every session it created (startup cleanup).
        let b = s.create(&bob, None, "none").await.unwrap();
        assert_eq!(s.list("loop").await.len(), 1);
        s.delete(&b.id, "loop").await.unwrap();
        // Another client reaches none of them.
        let c = s.create(&ada, None, "none").await.unwrap();
        assert!(s.list("other").await.is_empty());
        assert_eq!(s.get(&c.id, "other").await, Err(SessionError::NotOwner));
    }

    #[tokio::test]
    async fn egress_lookup_follows_the_pod_the_session_saw() {
        let sessions = sessions();
        assert!(sessions.bound_to("fake-0", "uid-a").await.is_none());
        let info = sessions.create("loop", None, "none").await.unwrap();
        // Before the relay's first poll, any UID of the pod is accepted...
        assert_eq!(
            sessions
                .bound_to(&info.sandbox, "uid-a")
                .await
                .map(|i| i.id),
            Some(info.id.clone())
        );
        // ...once the relay polled as uid-a, a pod recreated under the same name is not.
        sessions
            .next_for_pod(&info.sandbox, Some("uid-a"), Duration::from_millis(10))
            .await;
        assert!(sessions.bound_to(&info.sandbox, "uid-a").await.is_some());
        assert!(sessions.bound_to(&info.sandbox, "uid-b").await.is_none());
    }
}
