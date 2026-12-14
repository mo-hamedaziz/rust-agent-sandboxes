//! The web UI (ADR-0028): server-rendered pages under `/ui`, behind the same caller authentication
//! as the API, so every page shows only the caller's own sessions and workspaces. Live session
//! updates arrive as HTML fragments over server-sent events; the only script (`/ui/app.js`) appends
//! them. No inline script or style: the content-security policy allows this origin only.
//!
//! Browsers reach it through `agent-cli ui`, a local proxy that adds the caller's token, so the
//! browser itself holds no credential.

use std::convert::Infallible;
use std::time::Duration;

use agent_protocol::{Event, EventKind, SessionSummary, State};
use axum::extract::{Extension, Form, Path, Query, State as AxState};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Router, middleware};
use dispatcher::auth::Caller;
use futures_util::{Stream, StreamExt, stream};
use k8s_openapi::api::batch::v1::{CronJob, Job};
use maud::{DOCTYPE, Markup, PreEscaped, html};
use serde::Deserialize;
use tokio_stream::wrappers::BroadcastStream;

use crate::agent::{Agent, AgentError};

/// What the UI pages need: the agent, and the API for the scheduled-runs page.
#[derive(Clone)]
pub struct Ui {
    pub agent: Agent,
    /// `None` in tests: the scheduled-runs page then says so.
    pub kube: Option<kube::Client>,
    pub namespace: String,
}

pub fn routes(ui: Ui) -> Router {
    Router::new()
        .route("/ui", get(|| async { Redirect::to("/ui/sessions") }))
        .route("/ui/app.css", get(css))
        .route("/ui/app.js", get(js))
        .route("/ui/sessions", get(sessions_page).post(create_session))
        .route("/ui/sessions/{id}", get(session_page))
        .route("/ui/sessions/{id}/messages", post(send_message))
        .route("/ui/sessions/{id}/delete", post(delete_session))
        .route("/ui/sessions/{id}/stream", get(stream))
        .route("/ui/workspaces", get(workspaces_page))
        .route("/ui/workspaces/{name}/delete", post(delete_workspace))
        .route("/ui/schedules", get(schedules_page))
        .layer(middleware::from_fn(same_origin_posts))
        .with_state(ui)
}

/// Refuse a form post sent from another site (CSRF): browsers say so in `Sec-Fetch-Site`, and an
/// `Origin` must match the host. The proxy checks the same; this is the second layer.
async fn same_origin_posts(req: axum::extract::Request, next: middleware::Next) -> Response {
    if req.method() == axum::http::Method::POST {
        let h = req.headers();
        let site_ok = h
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .is_none_or(|v| v == "same-origin" || v == "none");
        let origin_ok = match (h.get(header::ORIGIN), h.get(header::HOST)) {
            (Some(o), Some(host)) => o
                .to_str()
                .ok()
                .zip(host.to_str().ok())
                .is_some_and(|(o, host)| o.split_once("://").is_some_and(|(_, h)| h == host)),
            _ => true,
        };
        if !site_ok || !origin_ok {
            return (StatusCode::FORBIDDEN, "cross-site form post refused\n").into_response();
        }
    }
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; \
             form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
        ),
    );
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    // Not `no-referrer`: with it, browsers send `Origin: null` on form posts, which the origin checks refuse.
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    resp
}

fn page(title: &str, active: &str, body: Markup) -> Html<String> {
    let nav = [
        ("sessions", "/ui/sessions", "Sessions"),
        ("workspaces", "/ui/workspaces", "Workspaces"),
        ("schedules", "/ui/schedules", "Scheduled runs"),
    ];
    Html(
        html! {
            (DOCTYPE)
            html lang="en" {
                head {
                    meta charset="utf-8";
                    meta name="viewport" content="width=device-width, initial-scale=1";
                    title { (title) " · rust-agent-sandboxes" }
                    link rel="stylesheet" href="/ui/app.css";
                    script src="/ui/app.js" defer {}
                }
                body {
                    header.top {
                        a.brand href="/ui/sessions" { "rust-agent-sandboxes" }
                        nav {
                            @for (key, href, label) in nav {
                                a href=(href) class=[(key == active).then_some("on")] { (label) }
                            }
                        }
                    }
                    main { (body) }
                }
            }
        }
        .into_string(),
    )
}

fn ago(unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match now.saturating_sub(unix) {
        s if s < 60 => format!("{s}s ago"),
        s if s < 3600 => format!("{}m ago", s / 60),
        s if s < 86400 => format!("{}h ago", s / 3600),
        s => format!("{}d ago", s / 86400),
    }
}

fn state(s: &SessionSummary) -> (&'static str, &'static str) {
    match (s.active, s.running) {
        (_, true) => ("running", "Running"),
        (true, false) => ("idle", "Idle"),
        (false, false) => ("closed", "Closed"),
    }
}

fn error_page(e: AgentError) -> Response {
    let status = match &e {
        AgentError::NotFound => StatusCode::NOT_FOUND,
        AgentError::Busy => StatusCode::CONFLICT,
        AgentError::NoModel => StatusCode::SERVICE_UNAVAILABLE,
        AgentError::Refused { status, .. } => {
            StatusCode::from_u16(*status).unwrap_or(StatusCode::BAD_GATEWAY)
        }
        AgentError::Upstream(_) => StatusCode::BAD_GATEWAY,
    };
    (
        status,
        page(
            "Error",
            "",
            html! { h1 { "Something went wrong" } p.error { (e.to_string()) } p { a href="/ui/sessions" { "Back to sessions" } } },
        ),
    )
        .into_response()
}

/// Shown in place of the prompt forms when the agent loop runs without a model (ADR-0033).
fn no_model_notice() -> Markup {
    html! {
        p #no-model .muted {
            "No model is configured, so this agent loop cannot run turns. "
            "MCP clients still get sandboxes: connect one with " code { "agent-cli mcp" } "."
        }
    }
}

async fn sessions_page(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
) -> Html<String> {
    let sessions = ui.agent.list(&caller.username).await;
    // The profiles a session may be created with; `none` alone if they cannot be read.
    let profiles = ui
        .agent
        .egress_profiles(&caller.username)
        .await
        .unwrap_or_else(|_| {
            vec![agent_protocol::EgressProfile {
                name: agent_protocol::NO_EGRESS.into(),
                description: "No network".into(),
                hosts: Vec::new(),
                byte_cap: 0,
            }]
        });
    page(
        "Sessions",
        "sessions",
        html! {
            section.new {
                h1 { "New session" }
                @if ui.agent.model().is_some() {
                    form method="post" action="/ui/sessions" {
                        label { "Prompt" textarea name="prompt" rows="3" required placeholder="What should the agent do?" {} }
                        label.inline { "Named workspace (optional)" input name="workspace" placeholder="e.g. notes" pattern="[a-z0-9]([-a-z0-9]*[a-z0-9])?" maxlength="40"; }
                        label.inline { "Network"
                            select name="egress" {
                                @for p in &profiles {
                                    option value=(p.name) selected[p.name == agent_protocol::NO_EGRESS] title=(p.hosts.join(", ")) {
                                        (p.name) @if !p.description.is_empty() { " · " (p.description) }
                                    }
                                }
                            }
                        }
                        button type="submit" { "Start" }
                    }
                } @else {
                    (no_model_notice())
                }
            }
            section {
                h1 { "Your sessions" }
                @if sessions.is_empty() {
                    p.muted { "No sessions yet." }
                } @else {
                    table.list {
                        thead { tr { th { "Session" } th { "State" } th { "Workspace" } th { "Network" } th { "Events" } th { "Last activity" } } }
                        tbody {
                            @for s in &sessions {
                                @let (class, label) = state(s);
                                tr {
                                    td { a href={ "/ui/sessions/" (s.id) } { (s.title.as_deref().unwrap_or("(no message yet)")) } br; code.muted { (s.id) } }
                                    td { span class={ "badge " (class) } { (label) } }
                                    td { @if let Some(ws) = &s.workspace { code { (ws) } } @else { span.muted { "throwaway" } } }
                                    td { @if s.egress == agent_protocol::NO_EGRESS { span.muted { "none" } } @else { code { (s.egress) } } }
                                    td { (s.events) }
                                    td { (ago(s.updated_unix)) }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
}

#[derive(Deserialize)]
struct NewSession {
    prompt: String,
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    egress: String,
}

async fn create_session(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Form(form): Form<NewSession>,
) -> Response {
    let workspace = Some(form.workspace.trim()).filter(|w| !w.is_empty());
    let egress = Some(form.egress.trim()).filter(|e| !e.is_empty());
    let created = match ui.agent.create(&caller.username, workspace, egress).await {
        Ok(c) => c,
        Err(e) => return error_page(e),
    };
    if let Err(e) = ui
        .agent
        .send(&created.id, &caller.username, form.prompt)
        .await
    {
        return error_page(e);
    }
    Redirect::to(&format!("/ui/sessions/{}", created.id)).into_response()
}

/// One event as HTML, for the page and for the live stream alike.
fn event_html(e: &Event) -> Markup {
    let time = jiff_free_time(e.at_ms);
    match &e.kind {
        EventKind::Session {
            sandbox,
            workspace,
            egress,
            ..
        } => html! {
            div.ev.sys { span.t { (time) } "Sandbox " code { (sandbox) } " (gVisor)"
                @if let Some(ws) = workspace { " on workspace " code { (ws) } }
                @match egress.as_deref() {
                    Some(e) if e != agent_protocol::NO_EGRESS => { ", network " code { (e) } }
                    _ => { ", no network" }
                } }
        },
        EventKind::User { text } => {
            html! { div.ev.user { span.t { (time) } div.who { "You" } div.text { (text) } } }
        }
        EventKind::ToolUse { name, input, .. } => {
            let shown = match (name.as_str(), input.get("command").and_then(|c| c.as_str())) {
                ("bash", Some(cmd)) => format!("$ {cmd}"),
                _ => format!("{name} {input}"),
            };
            html! { div.ev.tool { span.t { (time) } pre.call { (shown) } } }
        }
        EventKind::ToolResult {
            content, is_error, ..
        } => html! {
            div class={ "ev result" @if *is_error { " err" } } { pre { (content) } }
        },
        EventKind::Assistant { text } => {
            html! { div.ev.agent { span.t { (time) } div.who { "Agent" } div.text { (text) } } }
        }
        EventKind::Status { state } => match state {
            State::Running => html! { div.ev.status data-state="running" { "Working…" } },
            State::Idle => html! { div.ev.status data-state="idle" { "Turn finished" } },
        },
        EventKind::Error { message } => {
            html! { div.ev.error { span.t { (time) } "Error: " (message) } }
        }
        EventKind::Closed { reason } => html! {
            div.ev.sys { span.t { (time) } "Sandbox released: " (reason) ". A new message continues the session on a new sandbox." }
        },
    }
}

/// HH:MM:SS (UTC) without a time-zone database.
fn jiff_free_time(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let s = (ms / 1000) % 86400;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

async fn session_page(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    let summary = ui
        .agent
        .list(&caller.username)
        .await
        .into_iter()
        .find(|s| s.id == id);
    let Some(summary) = summary else {
        return error_page(AgentError::NotFound);
    };
    let (history, _) = match ui.agent.subscribe(&id, &caller.username, 0).await {
        Ok(h) => h,
        Err(e) => return error_page(e),
    };
    let last = history.last().map(|e| e.seq).unwrap_or(0);
    let (class, label) = state(&summary);
    page(
        summary.title.as_deref().unwrap_or("Session"),
        "sessions",
        html! {
            div.head {
                h1 { (summary.title.as_deref().unwrap_or("Session")) }
                p.meta {
                    span class={ "badge " (class) } id="state" { (label) }
                    " " code { (id) }
                    @if let Some(ws) = &summary.workspace { " · workspace " code { (ws) } }
                    " · network " code #egress { (summary.egress) }
                    " · " (summary.events) " events"
                }
            }
            div #events data-stream={ "/ui/sessions/" (id) "/stream?after=" (last) } {
                @for e in &history { (event_html(e)) }
            }
            @if ui.agent.model().is_some() {
                form.send method="post" action={ "/ui/sessions/" (id) "/messages" } {
                    textarea name="text" rows="2" required placeholder="Send a message (a closed session continues on a new sandbox)" {}
                    button type="submit" { "Send" }
                }
            } @else {
                (no_model_notice())
            }
            form.danger method="post" action={ "/ui/sessions/" (id) "/delete" } {
                button type="submit" { "Delete session and its history" }
            }
        },
    )
    .into_response()
}

#[derive(Deserialize)]
struct Message {
    text: String,
}

async fn send_message(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Form(form): Form<Message>,
) -> Response {
    match ui.agent.send(&id, &caller.username, form.text).await {
        Ok(()) => Redirect::to(&format!("/ui/sessions/{id}")).into_response(),
        Err(e) => error_page(e),
    }
}

async fn delete_session(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Response {
    match ui.agent.delete(&id, &caller.username).await {
        Ok(()) => Redirect::to("/ui/sessions").into_response(),
        Err(e) => error_page(e),
    }
}

#[derive(Deserialize)]
struct After {
    #[serde(default)]
    after: u64,
}

/// Live events as HTML fragments: `data:` is the rendered event.
async fn stream(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
    Query(q): Query<After>,
) -> Response {
    match ui.agent.subscribe(&id, &caller.username, q.after).await {
        Ok((history, rx)) => Sse::new(fragments(history, rx))
            .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
            .into_response(),
        Err(e) => error_page(e),
    }
}

fn fragments(
    history: Vec<Event>,
    rx: tokio::sync::broadcast::Receiver<Event>,
) -> impl Stream<Item = Result<SseEvent, Infallible>> {
    let live = BroadcastStream::new(rx)
        .take_while(|r| std::future::ready(r.is_ok()))
        .filter_map(|r| async move { r.ok() });
    stream::iter(history).chain(live).map(|e| {
        Ok(SseEvent::default()
            .id(e.seq.to_string())
            .data(event_html(&e).into_string()))
    })
}

async fn workspaces_page(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let list = match ui.agent.workspaces(&caller.username).await {
        Ok(l) => l,
        Err(e) => return error_page(e),
    };
    page(
        "Workspaces",
        "workspaces",
        html! {
            h1 { "Your workspaces" }
            p.muted { "A named workspace keeps /workspace between sessions. Unused ones are deleted after 7 days." }
            @if list.is_empty() {
                p.muted { "No named workspaces." }
            } @else {
                table.list {
                    thead { tr { th { "Name" } th { "State" } th { "Last used" } th {} } }
                    tbody {
                        @for w in &list {
                            tr {
                                td { code { (w.name) } }
                                td { @if w.in_use { span.badge.running { "In use" } } @else { span.badge.closed { "Free" } } }
                                td { (w.last_used_unix.map(ago).unwrap_or_else(|| "never".into())) }
                                td {
                                    @if !w.in_use {
                                        form.inline method="post" action={ "/ui/workspaces/" (w.name) "/delete" } {
                                            button.small type="submit" { "Delete with its files" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
    .into_response()
}

async fn delete_workspace(
    AxState(ui): AxState<Ui>,
    Extension(caller): Extension<Caller>,
    Path(name): Path<String>,
) -> Response {
    match ui.agent.delete_workspace(&caller.username, &name).await {
        Ok(()) => Redirect::to("/ui/workspaces").into_response(),
        Err(e) => error_page(e),
    }
}

/// CronJobs and their recent Jobs in the agent loop's namespace, read-only.
async fn schedules_page(AxState(ui): AxState<Ui>) -> Response {
    let Some(client) = ui.kube.clone() else {
        return page(
            "Scheduled runs",
            "schedules",
            html! { h1 { "Scheduled runs" } p.muted { "Not available here (no Kubernetes API)." } },
        )
        .into_response();
    };
    let cronjobs: kube::Api<CronJob> = kube::Api::namespaced(client.clone(), &ui.namespace);
    let jobs: kube::Api<Job> = kube::Api::namespaced(client, &ui.namespace);
    let selector = kube::api::ListParams::default().labels("app.kubernetes.io/name=scheduled-run");
    let (cronjobs, jobs) = match tokio::try_join!(cronjobs.list(&selector), jobs.list(&selector)) {
        Ok((c, j)) => (c.items, j.items),
        Err(e) => {
            return error_page(AgentError::Upstream(format!("reading scheduled runs: {e}")));
        }
    };
    let job_state = |j: &Job| {
        let st = j.status.clone().unwrap_or_default();
        if st.succeeded.unwrap_or(0) > 0 {
            ("idle", "Succeeded")
        } else if st.failed.unwrap_or(0) > 0 {
            ("error", "Failed")
        } else {
            ("running", "Running")
        }
    };
    page(
        "Scheduled runs",
        "schedules",
        html! {
            h1 { "Scheduled runs" }
            p.muted { "CronJobs in " code { (ui.namespace) } " that send a prompt to the agent. They are changed through Git and Flux; this page only shows them." }
            @if cronjobs.is_empty() { p.muted { "None." } }
            @for cj in &cronjobs {
                @let name = cj.metadata.name.clone().unwrap_or_default();
                @let spec = cj.spec.clone();
                @let args = spec.job_template.spec.as_ref()
                    .and_then(|s| s.template.spec.as_ref())
                    .and_then(|p| p.containers.first())
                    .and_then(|c| c.args.clone())
                    .unwrap_or_default();
                @let workspace = args.iter().position(|a| a == "--workspace").and_then(|i| args.get(i + 1)).cloned();
                @let prompt = args.last().cloned().unwrap_or_default();
                section.card {
                    h2 { code { (name) } }
                    p.meta {
                        "Schedule " code { (spec.schedule) }
                        @if let Some(tz) = &spec.time_zone { " (" (tz) ")" }
                        " · "
                        @if spec.suspend.unwrap_or(false) { span.badge.closed { "Suspended" } } @else { span.badge.idle { "Active" } }
                        @if let Some(ws) = &workspace { " · workspace " code { (ws) } }
                    }
                    blockquote { (prompt) }
                    @let recent = recent_jobs(&jobs, &name);
                    @if recent.is_empty() { p.muted { "No runs kept." } } @else {
                        table.list {
                            thead { tr { th { "Run" } th { "Result" } th { "Started" } } }
                            tbody {
                                @for j in recent.iter().take(5) {
                                    @let (class, label) = job_state(j);
                                    tr {
                                        td { code { (j.metadata.name.clone().unwrap_or_default()) } }
                                        td { span class={ "badge " (class) } { (label) } }
                                        td { (j.metadata.creation_timestamp.clone().map(|t| ago(t.0.as_second().max(0) as u64)).unwrap_or_default()) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
    )
    .into_response()
}

/// Jobs a CronJob started, newest first.
fn recent_jobs<'a>(jobs: &'a [Job], cronjob: &str) -> Vec<&'a Job> {
    let mut out: Vec<&Job> = jobs
        .iter()
        .filter(|j| {
            j.metadata
                .owner_references
                .as_ref()
                .is_some_and(|o| o.iter().any(|o| o.kind == "CronJob" && o.name == cronjob))
        })
        .collect();
    out.sort_by_key(|j| {
        std::cmp::Reverse(
            j.metadata
                .creation_timestamp
                .clone()
                .map(|t| t.0.as_second()),
        )
    });
    out
}

async fn css() -> impl IntoResponse {
    static CSS: &str = include_str!("ui/app.css");
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/css; charset=utf-8"),
    );
    (h, CSS)
}

async fn js() -> impl IntoResponse {
    static JS: &str = include_str!("ui/app.js");
    let mut h = HeaderMap::new();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    (h, PreEscaped(JS).into_string())
}
