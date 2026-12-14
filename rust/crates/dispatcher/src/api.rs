//! The two HTTP APIs, on separate ports so network policy can tell them apart:
//! - sandbox API (8080): relays long-poll for tool calls and post results;
//! - control API (8081): the agent loop creates and deletes sessions (each with an egress
//!   profile, ADR-0035) and calls tools over MCP; the egress proxy looks up which session a
//!   sandbox pod belongs to, with its profile's hosts and byte cap (ADR-0034).

use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router, middleware};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use sandbox_protocol::{
    ARCHIVE_MAX_BYTES, MAX_SANDBOX_MESSAGE, NEXT_PATH, PackInput, Packed, RESULTS_PATH, Tool,
    ToolResult, UnpackInput, decode_archive, encode_archive,
};
use serde::Deserialize;
use serde_json::json;
use tower::ServiceExt;

use crate::auth::{self, Caller, Policy};
use crate::mcp::{SandboxTools, SessionRef};
use crate::profiles::{self, Profiles};
use crate::sessions::{Principal, SessionError, Sessions};

/// Longest long-poll a relay may ask for.
const MAX_WAIT: Duration = Duration::from_secs(55);

pub fn sandbox_router(sessions: Sessions, policy: Policy) -> Router {
    Router::new()
        .route(NEXT_PATH, get(next))
        // A pull's result carries the workspace archive (ADR-0036).
        .route(
            RESULTS_PATH,
            post(results).layer(DefaultBodyLimit::max(MAX_SANDBOX_MESSAGE)),
        )
        .layer(middleware::from_fn_with_state(policy, auth::require))
        .with_state(sessions)
}

#[derive(Deserialize)]
struct WaitQuery {
    wait: Option<u64>,
}

async fn next(
    State(sessions): State<Sessions>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<WaitQuery>,
) -> Response {
    let pod = caller.pod_name.expect("policy requires a pod");
    let wait = Duration::from_secs(q.wait.unwrap_or(25)).min(MAX_WAIT);
    match sessions
        .next_for_pod(&pod, caller.pod_uid.as_deref(), wait)
        .await
    {
        Some(call) => Json(call).into_response(),
        None => StatusCode::NO_CONTENT.into_response(),
    }
}

async fn results(
    State(sessions): State<Sessions>,
    Extension(caller): Extension<Caller>,
    Json(result): Json<ToolResult>,
) -> StatusCode {
    let pod = caller.pod_name.expect("policy requires a pod");
    if sessions
        .deliver(&pod, caller.pod_uid.as_deref(), result)
        .await
    {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    }
}

/// Egress API (ADR-0034), served on the control port: the egress proxy asks which session, if
/// any, a sandbox pod belongs to, and what its egress profile allows (ADR-0035). Only the egress
/// proxy's service account may call it.
pub const EGRESS_POD_PATH: &str = "/v1/egress/pods/{pod}";
/// The egress profiles a session may be created with (control clients).
pub const EGRESS_PROFILES_PATH: &str = "/v1/egress/profiles";

#[derive(Clone)]
struct EgressState {
    sessions: Sessions,
    profiles: Profiles,
}

pub fn egress_router(sessions: Sessions, policy: Policy, profiles: Profiles) -> Router {
    Router::new()
        .route(EGRESS_POD_PATH, get(egress_pod))
        .layer(middleware::from_fn_with_state(policy, auth::require))
        .with_state(EgressState { sessions, profiles })
}

#[derive(Deserialize)]
struct UidQuery {
    uid: String,
}

async fn egress_pod(
    State(st): State<EgressState>,
    Path(pod): Path<String>,
    Query(q): Query<UidQuery>,
) -> Response {
    match st.sessions.bound_to(&pod, &q.uid).await {
        Some(info) => {
            // Looked up for every connection, so a change to the profiles applies at once. A
            // profile that is gone, or a file that cannot be read, allows nothing.
            let profile = match st.profiles.get(&info.egress) {
                Ok(Some(p)) => p,
                Ok(None) => {
                    tracing::warn!(
                        session = info.id,
                        egress = info.egress,
                        "egress profile no longer exists"
                    );
                    profiles::Profile {
                        description: String::new(),
                        hosts: Vec::new(),
                        byte_cap: 0,
                    }
                }
                Err(e) => {
                    tracing::warn!(session = info.id, "egress profiles: {e:#}");
                    return (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({ "error": "egress profiles unreadable" })),
                    )
                        .into_response();
                }
            };
            Json(json!({
                "session": info.id,
                "owner": info.owner,
                "egress": info.egress,
                "hosts": profile.hosts,
                "byte_cap": profile.byte_cap,
            }))
            .into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "no session for this pod" })),
        )
            .into_response(),
    }
}

/// Hostnames the MCP endpoint accepts in `Host` (rmcp's DNS-rebinding check; entries without a
/// port match any port).
pub const MCP_ALLOWED_HOSTS: &[&str] = &[
    "dispatcher.agent-sandboxes.svc.cluster.local",
    "dispatcher.agent-sandboxes.svc",
    "dispatcher.agent-sandboxes",
    "localhost",
    "127.0.0.1",
];

#[derive(Clone)]
struct ControlState {
    sessions: Sessions,
    profiles: Profiles,
    mcp: StreamableHttpService<SandboxTools, LocalSessionManager>,
}

pub fn control_router(sessions: Sessions, policy: Policy, profiles: Profiles) -> Router {
    let tools_sessions = sessions.clone();
    let mcp = StreamableHttpService::new(
        move || Ok(SandboxTools::new(tools_sessions.clone())),
        Default::default(),
        StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_sse_keep_alive(None)
            .with_allowed_hosts(MCP_ALLOWED_HOSTS.iter().copied()),
    );
    Router::new()
        .route("/v1/sessions", post(create_session).get(list_sessions))
        .route("/v1/sessions/{id}", get(get_session).delete(delete_session))
        .route("/v1/sessions/{id}/mcp", any(mcp_endpoint))
        .route("/v1/mcp", any(fixed_mcp))
        .route("/v1/workspaces", get(list_workspaces))
        .route(EGRESS_PROFILES_PATH, get(list_profiles))
        .route(
            "/v1/workspaces/{name}",
            axum::routing::delete(delete_workspace),
        )
        .route(
            WORKSPACE_FILES_PATH,
            axum::routing::put(push_files)
                .layer(DefaultBodyLimit::max(ARCHIVE_MAX_BYTES))
                .get(pull_files),
        )
        .layer(middleware::from_fn_with_state(policy, auth::require))
        .with_state(ControlState {
            sessions,
            profiles,
            mcp,
        })
}

/// The caller, or the person a delegating caller acts for.
fn principal(caller: &Caller) -> Principal {
    match &caller.on_behalf {
        Some(person) => Principal::on_behalf(&caller.username, person),
        None => caller.username.as_str().into(),
    }
}

fn session_error(e: SessionError) -> Response {
    let status = match e {
        SessionError::NotFound | SessionError::NotOwner | SessionError::WorkspaceNotFound => {
            StatusCode::NOT_FOUND
        }
        SessionError::Limit(_) => StatusCode::TOO_MANY_REQUESTS,
        SessionError::Sandbox(_) | SessionError::WorkspaceStore(_) => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        SessionError::InvalidWorkspace(_) => StatusCode::BAD_REQUEST,
        SessionError::WorkspaceBusy(_) | SessionError::WorkspaceDeleting(_) => StatusCode::CONFLICT,
        SessionError::WorkspaceNotOwner(_) => StatusCode::FORBIDDEN,
    };
    (status, Json(json!({ "error": e.to_string() }))).into_response()
}

fn mcp_path(id: &str) -> String {
    format!("/v1/sessions/{id}/mcp")
}

/// Body of `POST /v1/sessions`; it may be empty.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct CreateSession {
    /// Named workspace that outlives the session (ADR-0021).
    workspace: Option<String>,
    /// Egress profile (ADR-0035); `none` when absent.
    egress: Option<String>,
}

/// A refusal to answer with: status and message.
struct Refusal(StatusCode, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

/// The egress profile asked for (`none` when absent), or the refusal to send: 400 for a name
/// that is not a profile, 503 when the profiles cannot be read.
fn choose_egress(profiles: &Profiles, asked: Option<&str>) -> Result<String, Refusal> {
    let name = asked.unwrap_or(profiles::NONE);
    let refuse = |status: StatusCode, msg: String| Err(Refusal(status, msg));
    if let Err(e) = profiles::validate_name(name) {
        return refuse(StatusCode::BAD_REQUEST, e);
    }
    match profiles.get(name) {
        Ok(Some(_)) => Ok(name.to_string()),
        Ok(None) => {
            let known = profiles
                .list()
                .map(|l| l.into_iter().map(|p| p.name).collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            refuse(
                StatusCode::BAD_REQUEST,
                format!("unknown egress profile {name:?} (profiles: {known})"),
            )
        }
        Err(e) => refuse(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("egress profiles unreadable: {e:#}"),
        ),
    }
}

async fn list_profiles(State(st): State<ControlState>) -> Response {
    match st.profiles.list() {
        Ok(list) => Json(list).into_response(),
        Err(e) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": format!("egress profiles unreadable: {e:#}") })),
        )
            .into_response(),
    }
}

async fn create_session(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    body: axum::body::Bytes,
) -> Response {
    let req: CreateSession = if body.iter().all(u8::is_ascii_whitespace) {
        CreateSession::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(req) => req,
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": format!("invalid body: {e}") })),
                )
                    .into_response();
            }
        }
    };
    let egress = match choose_egress(&st.profiles, req.egress.as_deref()) {
        Ok(name) => name,
        Err(refusal) => return refusal.into_response(),
    };
    match st
        .sessions
        .create(&principal(&caller), req.workspace.as_deref(), &egress)
        .await
    {
        Ok(info) => {
            let mcp = mcp_path(&info.id);
            (
                StatusCode::CREATED,
                Json(json!({
                    "id": info.id,
                    "sandbox": info.sandbox,
                    "mcp": mcp,
                    "workspace": info.workspace,
                    "egress": info.egress,
                })),
            )
                .into_response()
        }
        Err(e) => session_error(e),
    }
}

async fn list_workspaces(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    match st.sessions.workspaces(&principal(&caller)).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => session_error(e),
    }
}

async fn delete_workspace(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
) -> Response {
    match st
        .sessions
        .delete_workspace(&name, &principal(&caller))
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => session_error(e),
    }
}

/// A workspace's files, as a gzip-compressed tar (step 13, ADR-0036): `PUT` unpacks one into the
/// workspace (created if needed), `GET` packs the workspace (`?exclude=GLOB`, repeated).
pub const WORKSPACE_FILES_PATH: &str = "/v1/workspaces/{name}/files";

/// Header of a pull's response: what was packed and skipped (ASCII; other characters become `?`).
pub const SUMMARY_HEADER: &str = "x-workspace-summary";

async fn push_files(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    let tool = Tool::WorkspaceUnpack(UnpackInput {
        archive: encode_archive(&body),
    });
    drop(body);
    match st.sessions.transfer(&principal(&caller), &name, tool).await {
        Ok(r) if !r.is_error => Json(json!({ "summary": r.content })).into_response(),
        Ok(r) => Refusal(StatusCode::BAD_REQUEST, r.content).into_response(),
        Err(e) => session_error(e),
    }
}

async fn pull_files(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let exclude = query
        .into_iter()
        .filter(|(k, _)| k == "exclude")
        .map(|(_, v)| v)
        .collect();
    let tool = Tool::WorkspacePack(PackInput { exclude });
    let r = match st.sessions.transfer(&principal(&caller), &name, tool).await {
        Ok(r) => r,
        Err(e) => return session_error(e),
    };
    if r.is_error {
        return Refusal(StatusCode::UNPROCESSABLE_ENTITY, r.content).into_response();
    }
    let packed = serde_json::from_str::<Packed>(&r.content)
        .map_err(|e| e.to_string())
        .and_then(|p| Ok((decode_archive(&p.archive)?, p.summary)));
    match packed {
        Ok((bytes, summary)) => (
            [
                (
                    axum::http::header::CONTENT_TYPE,
                    "application/gzip".to_string(),
                ),
                (
                    axum::http::HeaderName::from_static(SUMMARY_HEADER),
                    ascii(&summary),
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => Refusal(
            StatusCode::BAD_GATEWAY,
            format!("the sandbox sent a bad archive: {e}"),
        )
        .into_response(),
    }
}

/// Printable ASCII only, for a header value.
fn ascii(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c == ' ' || c.is_ascii_graphic() {
                c
            } else {
                '?'
            }
        })
        .collect()
}

async fn list_sessions(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
) -> Response {
    Json(st.sessions.list(&principal(&caller)).await).into_response()
}

async fn get_session(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    match st.sessions.get(&id, &principal(&caller)).await {
        Ok(info) => Json(info).into_response(),
        Err(e) => session_error(e),
    }
}

async fn delete_session(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    match st.sessions.delete(&id, &principal(&caller)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => session_error(e),
    }
}

/// One MCP endpoint per session: check the session and its owner here, then hand the request to
/// the rmcp service with the session attached, where the tool handler finds it.
async fn mcp_endpoint(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    mut req: Request,
) -> Response {
    if let Err(e) = st.sessions.get(&id, &principal(&caller)).await {
        return session_error(e);
    }
    req.extensions_mut().insert(SessionRef {
        id,
        who: principal(&caller),
    });
    match st.mcp.oneshot(req).await {
        Ok(resp) => resp.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Header naming an MCP session (Streamable HTTP).
pub const MCP_SESSION_HEADER: &str = "mcp-session-id";
/// Optional header (or `?workspace=` query) on `initialize`: the named workspace for the sandbox.
pub const WORKSPACE_HEADER: &str = "x-sandbox-workspace";
/// Optional header (or `?egress=` query) on `initialize`: the sandbox's egress profile (ADR-0035).
pub const EGRESS_HEADER: &str = "x-sandbox-egress";

#[derive(Deserialize, Default)]
struct McpQuery {
    workspace: Option<String>,
    egress: Option<String>,
}

/// The fixed MCP endpoint (ADR-0031): any MCP client gets one sandbox per MCP session.
/// - `POST` `initialize` without `Mcp-Session-Id`: a new sandbox session (on the named workspace if
///   given, with the egress profile if given), whose id becomes the MCP session id (response
///   header);
/// - `POST` with `Mcp-Session-Id`: that sandbox's MCP handler, for its owner only (404 otherwise,
///   which tells a client to initialize again);
/// - `DELETE` with `Mcp-Session-Id`: release the sandbox;
/// - `GET` (a server-to-client stream): not offered, 405.
async fn fixed_mcp(
    State(st): State<ControlState>,
    Extension(caller): Extension<Caller>,
    Query(q): Query<McpQuery>,
    req: Request,
) -> Response {
    let who = principal(&caller);
    let session = req
        .headers()
        .get(MCP_SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let method = req.method().clone();
    match (method, session) {
        (axum::http::Method::DELETE, Some(id)) => match st.sessions.delete(&id, &who).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(e) => session_error(e),
        },
        (axum::http::Method::POST, Some(id)) => {
            if let Err(e) = st.sessions.get(&id, &who).await {
                return session_error(e);
            }
            forward_mcp(&st, req, id, who).await
        }
        (axum::http::Method::POST, None) => {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, 4 << 20).await else {
                return (StatusCode::PAYLOAD_TOO_LARGE, "request too large\n").into_response();
            };
            let initialize = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .is_some_and(|v| v["method"] == "initialize");
            if !initialize {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "error": "missing Mcp-Session-Id: send initialize first" })),
                )
                    .into_response();
            }
            let workspace = q.workspace.or_else(|| {
                parts
                    .headers
                    .get(WORKSPACE_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            });
            let asked = q.egress.or_else(|| {
                parts
                    .headers
                    .get(EGRESS_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            });
            let egress = match choose_egress(&st.profiles, asked.as_deref()) {
                Ok(name) => name,
                Err(refusal) => return refusal.into_response(),
            };
            let info = match st
                .sessions
                .create(&who, workspace.as_deref(), &egress)
                .await
            {
                Ok(info) => info,
                Err(e) => return session_error(e),
            };
            let req = Request::from_parts(parts, axum::body::Body::from(bytes));
            let resp = forward_mcp(&st, req, info.id.clone(), who.clone()).await;
            if !resp.status().is_success() {
                let _ = st.sessions.delete(&info.id, &who).await;
            }
            resp
        }
        (axum::http::Method::GET, _) => (
            StatusCode::METHOD_NOT_ALLOWED,
            [(axum::http::header::ALLOW, "POST, DELETE")],
        )
            .into_response(),
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "missing Mcp-Session-Id" })),
        )
            .into_response(),
    }
}

/// Hand an MCP request to the session's handler and name the session in the response.
async fn forward_mcp(st: &ControlState, mut req: Request, id: String, who: Principal) -> Response {
    // The handler itself is stateless; the session lives here.
    req.headers_mut().remove(MCP_SESSION_HEADER);
    req.extensions_mut().insert(SessionRef {
        id: id.clone(),
        who,
    });
    let mut resp = match st.mcp.clone().oneshot(req).await {
        Ok(resp) => resp.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    if let Ok(v) = axum::http::HeaderValue::from_str(&id) {
        resp.headers_mut().insert(MCP_SESSION_HEADER, v);
    }
    resp
}
