//! The agent loop's HTTP API (see `agent-protocol` for the routes). Reached only through
//! `kubectl port-forward`: the agent-control policy admits no in-cluster ingress.

use std::convert::Infallible;
use std::time::Duration;

use agent_protocol::{CreateSession, UserMessage};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use dispatcher::auth::{self, Caller, Policy};
use futures_util::{Stream, StreamExt, stream};
use serde::Deserialize;
use serde_json::json;
use tokio_stream::wrappers::BroadcastStream;

use crate::agent::{Agent, AgentError};

/// Every API route requires a caller token for the `agent-loop` audience from an allowed service
/// account (ADR-0024); sessions and workspaces belong to that caller. `/healthz` stays open for the
/// kubelet's probe.
pub fn router(agent: Agent, policy: Policy) -> Router {
    router_with_ui(agent, policy, None, "agent-control")
}

/// The API and the web UI (ADR-0028), both behind caller authentication. `kube` lets the UI show
/// the scheduled runs in `namespace`.
pub fn router_with_ui(
    agent: Agent,
    policy: Policy,
    kube: Option<kube::Client>,
    namespace: &str,
) -> Router {
    let ui = crate::ui::routes(crate::ui::Ui {
        agent: agent.clone(),
        kube,
        namespace: namespace.to_string(),
    });
    let api = Router::new()
        .route("/v1/sessions", post(create).get(list))
        .route("/v1/sessions/{id}", axum::routing::delete(delete))
        .route("/v1/sessions/{id}/messages", post(send))
        .route("/v1/sessions/{id}/events", get(events))
        .route("/v1/mcp", axum::routing::any(mcp_proxy))
        .route("/v1/workspaces", get(workspaces))
        .route("/v1/egress-profiles", get(egress_profiles))
        .route(
            "/v1/workspaces/{name}",
            axum::routing::delete(delete_workspace),
        )
        .route(
            "/v1/workspaces/{name}/files",
            axum::routing::put(push_files)
                .layer(DefaultBodyLimit::max(sandbox_protocol::ARCHIVE_MAX_BYTES))
                .get(pull_files),
        )
        .with_state(agent)
        .merge(ui)
        .layer(middleware::from_fn_with_state(policy, auth::require));
    Router::new()
        .merge(api)
        .route("/healthz", get(|| async { "ok\n" }))
}

fn error(e: AgentError) -> Response {
    let status = match e {
        AgentError::NotFound => StatusCode::NOT_FOUND,
        AgentError::Busy => StatusCode::CONFLICT,
        AgentError::NoModel => StatusCode::SERVICE_UNAVAILABLE,
        AgentError::Upstream(_) => StatusCode::BAD_GATEWAY,
        AgentError::Refused { status, .. } => {
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY)
        }
    };
    (status, Json(json!({ "error": e.to_string() }))).into_response()
}

async fn create(
    State(agent): State<Agent>,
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
    match agent
        .create(
            &caller.username,
            req.workspace.as_deref(),
            req.egress.as_deref(),
        )
        .await
    {
        Ok(created) => (StatusCode::CREATED, Json(created)).into_response(),
        Err(e) => error(e),
    }
}

async fn list(State(agent): State<Agent>, Extension(caller): Extension<Caller>) -> Response {
    Json(agent.list(&caller.username).await).into_response()
}

async fn egress_profiles(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
) -> Response {
    match agent.egress_profiles(&caller.username).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => error(e),
    }
}

async fn workspaces(State(agent): State<Agent>, Extension(caller): Extension<Caller>) -> Response {
    match agent.workspaces(&caller.username).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => error(e),
    }
}

async fn delete_workspace(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
) -> Response {
    match agent.delete_workspace(&caller.username, &name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `PUT`: unpack a gzip-compressed tar into the caller's workspace (created if needed).
async fn push_files(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    match agent.push_files(&caller.username, &name, body).await {
        Ok(summary) => Json(json!({ "summary": summary })).into_response(),
        Err(e) => error(e),
    }
}

/// `GET`: the caller's workspace as a gzip-compressed tar (`?exclude=GLOB`, repeated).
async fn pull_files(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
    Query(query): Query<Vec<(String, String)>>,
) -> Response {
    let exclude: Vec<String> = query
        .into_iter()
        .filter(|(k, _)| k == "exclude")
        .map(|(_, v)| v)
        .collect();
    match agent.pull_files(&caller.username, &name, &exclude).await {
        Ok((bytes, summary)) => (
            [
                (
                    axum::http::header::CONTENT_TYPE,
                    "application/gzip".to_string(),
                ),
                (
                    axum::http::HeaderName::from_static(dispatcher::api::SUMMARY_HEADER),
                    summary,
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(e) => error(e),
    }
}

async fn delete(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    match agent.delete(&id, &caller.username).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

async fn send(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Json(msg): Json<UserMessage>,
) -> Response {
    match agent.send(&id, &caller.username, msg.text).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(e),
    }
}

#[derive(Deserialize)]
struct After {
    #[serde(default)]
    after: u64,
}

async fn events(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<After>,
) -> Response {
    match agent.subscribe(&id, &caller.username, q.after).await {
        Ok((history, rx)) => Sse::new(event_stream(history, rx))
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response(),
        Err(e) => error(e),
    }
}

/// History first, then live events. A client that falls too far behind is disconnected and can
/// reconnect with `after=<last seq>`.
fn event_stream(
    history: Vec<agent_protocol::Event>,
    rx: tokio::sync::broadcast::Receiver<agent_protocol::Event>,
) -> impl Stream<Item = Result<SseEvent, Infallible>> {
    let live = BroadcastStream::new(rx)
        .take_while(|r| std::future::ready(r.is_ok()))
        .filter_map(|r| async move { r.ok() });
    stream::iter(history)
        .chain(live)
        .map(|e| Ok(SseEvent::default().data(serde_json::to_string(&e).unwrap_or_default())))
}

/// MCP headers passed through in each direction.
const MCP_REQUEST_HEADERS: &[&str] = &[
    "content-type",
    "accept",
    "mcp-session-id",
    "mcp-protocol-version",
    "last-event-id",
    "x-sandbox-workspace",
    "x-sandbox-egress",
];
const MCP_RESPONSE_HEADERS: &[&str] = &["content-type", "mcp-session-id", "allow", "cache-control"];

/// The MCP front door (ADR-0031): any MCP client of an authenticated person reaches the
/// dispatcher's fixed MCP endpoint through here, the dispatcher acting for that person. Each MCP
/// session gets its own sandbox there; this only relays, streaming the answer back.
async fn mcp_proxy(
    State(agent): State<Agent>,
    Extension(caller): Extension<Caller>,
    req: axum::extract::Request,
) -> Response {
    let path = match req.uri().query() {
        Some(q) => format!("/v1/mcp?{q}"),
        None => "/v1/mcp".to_string(),
    };
    let method = req.method().clone();
    let control = agent.dispatcher_for(&caller.username);
    let mut upstream = match control.request(method, &path) {
        Ok(r) => r,
        Err(e) => return error(AgentError::Upstream(format!("{e:#}"))),
    };
    for name in MCP_REQUEST_HEADERS {
        if let Some(v) = req.headers().get(*name) {
            upstream = upstream.header(*name, v.as_bytes());
        }
    }
    let Ok(body) = axum::body::to_bytes(req.into_body(), 4 << 20).await else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "request too large\n").into_response();
    };
    let resp = match upstream.body(body).send().await {
        Ok(r) => r,
        Err(e) => return error(AgentError::Upstream(format!("dispatcher: {e}"))),
    };
    let mut out = axum::http::Response::builder().status(resp.status().as_u16());
    for name in MCP_RESPONSE_HEADERS {
        if let Some(v) = resp.headers().get(*name) {
            out = out.header(*name, v.as_bytes());
        }
    }
    out.body(axum::body::Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}
