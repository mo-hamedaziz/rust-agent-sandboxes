//! The agent loop's API, shared by `agent-loop` (server) and `agent-cli` (client).
//!
//! - `POST /v1/sessions` with an optional [`CreateSession`] -> [`SessionCreated`]; 409 when the named
//!   workspace is in use
//! - `GET /v1/sessions` -> `[SessionSummary]`
//! - `POST /v1/sessions/{id}/messages` with [`UserMessage`] -> 202, or 409 while a turn runs
//! - `GET /v1/sessions/{id}/events?after=<seq>` -> server-sent events, one [`Event`] per `data:`
//!   line: the session's history first, then live events
//! - `DELETE /v1/sessions/{id}` -> 204, the sandbox is released
//! - `GET /v1/workspaces` -> `[WorkspaceSummary]`
//! - `DELETE /v1/workspaces/{name}` -> 204, the workspace and its files are deleted; 409 while in use
//! - `GET /v1/egress-profiles` -> `[EgressProfile]`: what a session may be created with (ADR-0035)
//! - `PUT /v1/workspaces/{name}/files` with a gzip-compressed tar (at most 8 MiB) -> `{"summary"}`:
//!   unpacked into the workspace, created if needed (ADR-0036); 400 for an archive the sandbox
//!   refuses, 403 for someone else's workspace, 409 while in use, 413 over the cap
//! - `GET /v1/workspaces/{name}/files?exclude=GLOB` -> the workspace as a gzip-compressed tar,
//!   with [`WORKSPACE_SUMMARY_HEADER`]; 404 for no such workspace, 422 when it is over a cap

#[cfg(feature = "client")]
pub mod client;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CreateSession {
    /// Named workspace: `/workspace` lives on a volume that outlives the session, and later
    /// sessions with the same name find its files. Without it, the workspace is discarded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// Egress profile (ADR-0035): which hosts the sandbox may reach through the egress proxy.
    /// Without it, `none`: no network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub egress: Option<String>,
}

/// Header of a pull's response: what the sandbox packed and skipped (ASCII).
pub const WORKSPACE_SUMMARY_HEADER: &str = "x-workspace-summary";

/// The profile a session has when it names none.
pub const NO_EGRESS: &str = "none";

fn no_egress() -> String {
    NO_EGRESS.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionCreated {
    pub id: String,
    pub sandbox: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default = "no_egress")]
    pub egress: String,
}

/// An egress profile a session may be created with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EgressProfile {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Host names (exact, or `*.domain`).
    #[serde(default)]
    pub hosts: Vec<String>,
    /// Bytes per session, both ways together.
    #[serde(default)]
    pub byte_cap: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    /// The sandbox pod while the session is open, empty while closed.
    pub sandbox: String,
    pub running: bool,
    pub events: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default = "no_egress")]
    pub egress: String,
    /// Whether it has a sandbox now. A closed session keeps its history and continues on a new
    /// sandbox with the next message (durable sessions, ADR-0027).
    #[serde(default)]
    pub active: bool,
    /// The first message, shortened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub created_unix: u64,
    /// Time of the last event.
    #[serde(default)]
    pub updated_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub name: String,
    /// When a session on it last started or ended (Unix seconds).
    pub last_used_unix: Option<u64>,
    pub in_use: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessage {
    pub text: String,
}

/// One entry of a session's event stream, numbered from 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    /// When it happened, Unix milliseconds.
    #[serde(default)]
    pub at_ms: u64,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// First event of every session, and again each time it gets a new sandbox.
    Session {
        id: String,
        sandbox: String,
        model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        /// Egress profile; absent in events stored before profiles existed (`none`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        egress: Option<String>,
        /// The dispatcher session behind the sandbox (its claim is `session-<id>`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sandbox_session: Option<String>,
    },
    User {
        text: String,
    },
    /// The model called a tool.
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    /// What the sandbox returned (in full; the model may see a truncated copy).
    ToolResult {
        id: String,
        name: String,
        content: String,
        is_error: bool,
    },
    /// The model's answer, ending the turn.
    Assistant {
        text: String,
    },
    /// `running` when a turn starts, `idle` when it ends (after an answer, an error or the turn limit).
    Status {
        state: State,
    },
    Error {
        message: String,
    },
    /// The session's sandbox was released (idle timeout, sandbox gone, deleted). The next message
    /// continues it on a new sandbox, unless it was deleted.
    Closed {
        reason: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Idle,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_wire_format() {
        let e = Event {
            seq: 3,
            at_ms: 7,
            kind: EventKind::ToolUse {
                id: "t1".into(),
                name: "bash".into(),
                input: json!({"command": "ls"}),
            },
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(
            v,
            json!({"seq": 3, "at_ms": 7, "type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "ls"}})
        );
        assert_eq!(serde_json::from_value::<Event>(v).unwrap(), e);
        let s = Event {
            seq: 4,
            at_ms: 0,
            kind: EventKind::Status { state: State::Idle },
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({"seq": 4, "at_ms": 0, "type": "status", "state": "idle"})
        );
        // Events written before timestamps existed still parse.
        let old: Event =
            serde_json::from_value(json!({"seq": 1, "type": "user", "text": "hi"})).unwrap();
        assert_eq!(old.at_ms, 0);
    }
}
