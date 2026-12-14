//! The whole runtime in-process: agent loop -> fake model server (scripted model, Ollama's API and
//! a strict OpenAI-style one) and -> dispatcher (fake
//! claims, static tokens) -> real relay -> real executor, driven by the real client.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_loop::agent::{Agent, Config, SYSTEM_PROMPT};
use agent_loop::model::{Api, Model, Settings};
use agent_loop::store::Store;
use agent_protocol::client::{AgentClient, AgentToken};
use agent_protocol::{EventKind, State};
use axum::Json;
use axum::extract::State as AxState;
use axum::http::{HeaderMap, StatusCode};
use dispatcher::auth::{Authenticator, Caller, Policy};
use dispatcher::client::ControlClient;
use dispatcher::sandboxes::Sandboxes;
use dispatcher::sessions::{Limits, Sessions};
use sandbox_worker::{executor, relay, workspace::Workspace};
use serde_json::{Value, json};

const SANDBOX_SA: &str = "system:serviceaccount:agent-sandboxes:sandbox";
const LOOP_SA: &str = "system:serviceaccount:agent-control:agent-loop";
const ADA: &str = "system:serviceaccount:agent-users:ada";
const BOB: &str = "system:serviceaccount:agent-users:bob";
const STRANGER: &str = "system:serviceaccount:default:someone";

type Seen = Arc<Mutex<Vec<Value>>>;

/// A model that is scripted by name:
/// - `scripted`: asks for `uname -s` once, then answers with what the tool returned;
/// - `looping`: asks for a tool call every time (to hit the turn limit).
async fn fake_chat(AxState(seen): AxState<Seen>, Json(req): Json<Value>) -> Json<Value> {
    seen.lock().unwrap().push(req.clone());
    Json(json!({"model": req["model"], "message": script(&req), "done": true}))
}

/// The key the OpenAI-style fake accepts.
const KEY: &str = "test-key";

/// The same scripted model behind a strict OpenAI-style `/v1/chat/completions` (ADR-0039): it
/// refuses a missing or wrong key (401), and a request a strict server would refuse (400): Ollama
/// fields, a tool call whose arguments are not a string, a tool result that names no call of the
/// assistant message before it, or a call left unanswered.
async fn fake_openai(
    AxState(seen): AxState<Seen>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> Result<Json<Value>, (StatusCode, String)> {
    seen.lock().unwrap().push(req.clone());
    if headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(&format!("Bearer {KEY}"))
    {
        return Err((StatusCode::UNAUTHORIZED, "invalid api key".into()));
    }
    let bad = |m: String| Err((StatusCode::BAD_REQUEST, m));
    for field in ["think", "options"] {
        if req.get(field).is_some() {
            return bad(format!("unknown field {field}"));
        }
    }
    let mut open: Vec<String> = Vec::new();
    for m in req["messages"].as_array().unwrap() {
        match m["role"].as_str().unwrap() {
            "tool" => {
                if m.get("tool_name").is_some() {
                    return bad("unknown field tool_name".into());
                }
                let id = m["tool_call_id"].as_str().unwrap_or_default();
                let Some(i) = open.iter().position(|o| o == id) else {
                    return bad(format!("tool_call_id {id:?} answers no call"));
                };
                open.remove(i);
            }
            role => {
                if !open.is_empty() {
                    return bad(format!("calls {open:?} unanswered before a {role} message"));
                }
                for c in m["tool_calls"].as_array().into_iter().flatten() {
                    if !c["function"]["arguments"].is_string() || c["type"] != "function" {
                        return bad(format!("malformed tool call {c}"));
                    }
                    open.push(c["id"].as_str().unwrap().to_string());
                }
            }
        }
    }
    // The neutral scripted message, sent the way OpenAI-style servers do: string arguments,
    // ids, null content beside tool calls.
    let n = seen.lock().unwrap().len();
    let mut message = script(&req);
    let finish = if let Some(calls) = message["tool_calls"].as_array().cloned() {
        message["content"] = Value::Null;
        message["tool_calls"] = calls
            .iter()
            .enumerate()
            .map(|(k, c)| {
                json!({"id": format!("call_{n}_{k}"), "index": k, "type": "function",
                "function": {"name": c["function"]["name"],
                    "arguments": c["function"]["arguments"].to_string()}})
            })
            .collect();
        "tool_calls"
    } else {
        "stop"
    };
    Ok(Json(
        json!({"id": "chatcmpl-1", "object": "chat.completion", "model": req["model"],
        "choices": [{"index": 0, "message": message, "finish_reason": finish}]}),
    ))
}

/// What the scripted model says to a request, in the transcript's neutral form.
fn script(req: &Value) -> Value {
    let last = req["messages"].as_array().unwrap().last().unwrap().clone();
    let tool_call = json!({"role": "assistant", "content": "", "tool_calls": [
        {"function": {"name": "bash", "arguments": {"command": "echo kernel=$(uname -s)"}}}
    ]});
    match (
        req["model"].as_str().unwrap(),
        last["role"].as_str().unwrap(),
    ) {
        // A message asking for a plain answer gets one, saying how much history it was sent.
        ("scripted", "user") if last["content"].as_str().unwrap().contains("just answer") => {
            let users = req["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .count();
            json!({"role": "assistant", "content": format!("I was sent {users} user messages")})
        }
        ("looping", _) | ("scripted", "user") => tool_call,
        ("scripted", "tool") => {
            json!({"role": "assistant", "content": format!("The sandbox said: {}", last["content"].as_str().unwrap().trim())})
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// The model client for the fake server, in either dialect.
fn model_client(url: &str, api: Api, model: &str, key: Option<&str>) -> Model {
    Model::new(Settings {
        api,
        url: match api {
            Api::Ollama => url.to_string(),
            Api::OpenAi => format!("{url}/v1"),
        },
        model: model.into(),
        num_ctx: 8192,
        timeout: Duration::from_secs(10),
        api_key: key.map(str::to_string),
        reasoning_effort: None,
        ca_pem: None,
    })
    .unwrap()
}

async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

struct World {
    /// The agent loop as Ada.
    agent: AgentClient,
    agent_url: String,
    seen: Seen,
    /// The agent loop itself, to drive its reaper and startup cleanup.
    loop_: Agent,
    /// The dispatcher side, to end sessions there.
    dispatcher: Sessions,
    sandboxes: Sandboxes,
    control: ControlClient,
    _dir: tempfile::TempDir,
    store: Store,
    ollama_url: String,
    control_url: String,
}

async fn world(model: &str, max_tool_rounds: usize) -> World {
    world_with(model, max_tool_rounds, Duration::from_secs(3600)).await
}

async fn world_with(model: &str, max_tool_rounds: usize, idle_timeout: Duration) -> World {
    world_full(model, max_tool_rounds, idle_timeout, None).await
}

async fn world_full(
    model: &str,
    max_tool_rounds: usize,
    idle_timeout: Duration,
    db: Option<&std::path::Path>,
) -> World {
    world_api(
        Api::Ollama,
        Some(KEY),
        model,
        max_tool_rounds,
        idle_timeout,
        db,
    )
    .await
}

/// With `db`, sessions are stored in that SQLite file (durable sessions); otherwise in memory.
/// `api` picks the dialect the agent loop speaks to the fake model server, `key` its API key.
async fn world_api(
    api: Api,
    key: Option<&str>,
    model: &str,
    max_tool_rounds: usize,
    idle_timeout: Duration,
    db: Option<&std::path::Path>,
) -> World {
    let seen: Seen = Arc::default();
    let ollama_url = serve(
        axum::Router::new()
            .route("/api/chat", axum::routing::post(fake_chat))
            .route("/v1/chat/completions", axum::routing::post(fake_openai))
            .with_state(seen.clone()),
    )
    .await;

    let tokens: HashMap<String, Caller> = [
        (
            "loop",
            Caller {
                username: LOOP_SA.into(),
                pod_name: None,
                pod_uid: None,
                on_behalf: None,
            },
        ),
        (
            "pod0",
            Caller {
                username: SANDBOX_SA.into(),
                pod_name: Some("fake-0".into()),
                pod_uid: None,
                on_behalf: None,
            },
        ),
    ]
    .into_iter()
    .map(|(t, c)| (t.to_string(), c))
    .collect();
    let auth = Authenticator::Static(Arc::new(tokens));
    // The sandbox for pod fake-0 lives in `dir`; so does the dispatcher's profiles file.
    let dir = tempfile::tempdir().unwrap();
    let profiles_file = dir.path().join("profiles.json");
    std::fs::write(
        &profiles_file,
        r#"{"packages": {"description": "Package indexes", "hosts": ["pypi.org", "registry.npmjs.org"]}}"#,
    )
    .unwrap();
    let sandboxes = Sandboxes::fake();
    let sessions = Sessions::new(sandboxes.clone(), Limits::default());
    let dispatcher_sessions = sessions.clone();
    let sandbox_url = serve(dispatcher::api::sandbox_router(
        sessions.clone(),
        Policy {
            authenticator: auth.clone(),
            allowed_users: Arc::new(vec![SANDBOX_SA.into()]),
            require_pod: true,
            delegating_users: Arc::new(vec![]),
        },
    ))
    .await;
    let control_url = serve(dispatcher::api::control_router(
        sessions,
        Policy {
            authenticator: auth,
            allowed_users: Arc::new(vec![LOOP_SA.into()]),
            require_pod: false,
            delegating_users: Arc::new(vec![LOOP_SA.into()]),
        },
        dispatcher::profiles::Profiles::from_file(profiles_file),
    ))
    .await;

    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(dir.path().join("token"), "pod0").unwrap();
    let listener = executor::bind("127.0.0.1:0").await.unwrap();
    let executor_addr = listener.local_addr().unwrap().to_string();
    let ws = Workspace::new(&workspace).unwrap();
    tokio::spawn(async move { executor::serve(listener, ws).await.unwrap() });
    tokio::spawn(relay::run(relay::Config {
        dispatcher_url: sandbox_url,
        token_file: dir.path().join("token"),
        executor_addr,
        wait: Duration::from_secs(5),
        ca_file: None,
        egress: None,
    }));

    let (store, stored) = match db {
        Some(path) => Store::open(path).unwrap(),
        None => (Store::in_memory().unwrap(), vec![]),
    };
    let agent = Agent::new(
        // "none" starts the agent loop without a model, as MODEL=none does (ADR-0033).
        (model != "none").then(|| model_client(&ollama_url, api, model, key)),
        ControlClient::new(control_url.clone(), "loop"),
        Config {
            max_tool_rounds,
            idle_timeout,
            ..Config::default()
        },
        store.clone(),
        stored,
    );
    // Callers of the agent loop: two people and an unlisted account.
    let people: HashMap<String, Caller> = [
        ("ada-token", ADA),
        ("bob-token", BOB),
        ("stranger-token", STRANGER),
    ]
    .into_iter()
    .map(|(t, u)| {
        (
            t.to_string(),
            Caller {
                username: u.into(),
                pod_name: None,
                pod_uid: None,
                on_behalf: None,
            },
        )
    })
    .collect();
    let agent_policy = Policy {
        authenticator: Authenticator::Static(Arc::new(people)),
        allowed_users: Arc::new(vec!["system:serviceaccount:agent-users:*".into()]),
        require_pod: false,
        delegating_users: Arc::new(vec![]),
    };
    let agent_url = serve(agent_loop::api::router(agent.clone(), agent_policy)).await;
    World {
        agent: AgentClient::new(&agent_url).with_token(AgentToken::Static("ada-token".into())),
        agent_url,
        seen,
        loop_: agent,
        dispatcher: dispatcher_sessions,
        sandboxes,
        control: ControlClient::new(control_url.clone(), "loop"),
        _dir: dir,
        store,
        ollama_url,
        control_url: control_url.clone(),
    }
}

/// Send a message and collect this turn's events (from the session's current position) until idle.
async fn run_turn(w: &World, session: &str, text: &str) -> Vec<EventKind> {
    let after = w
        .agent
        .list_sessions()
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.id == session)
        .unwrap()
        .events;
    let mut events = w.agent.events(session, after).await.unwrap();
    w.agent.send(session, text).await.unwrap();
    let mut out = Vec::new();
    while let Some(e) = events.next_within(Duration::from_secs(20)).await.unwrap() {
        assert!(e.seq > after, "replayed an old event: {e:?}");
        let idle = matches!(e.kind, EventKind::Status { state: State::Idle });
        out.push(e.kind);
        if idle {
            break;
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_runs_the_models_tool_call_in_the_sandbox() {
    let w = world("scripted", 12).await;
    let session = w.agent.create_session(None).await.unwrap();
    assert_eq!(
        (session.sandbox.as_str(), session.model.as_str()),
        ("fake-0", "scripted")
    );

    let events = run_turn(&w, &session.id, "what kernel?").await;
    let kinds: Vec<&str> = events
        .iter()
        .map(|e| match e {
            EventKind::User { .. } => "user",
            EventKind::Status {
                state: State::Running,
            } => "running",
            EventKind::ToolUse { .. } => "tool_use",
            EventKind::ToolResult { .. } => "tool_result",
            EventKind::Assistant { .. } => "assistant",
            EventKind::Status { state: State::Idle } => "idle",
            other => panic!("unexpected event {other:?}"),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "user",
            "running",
            "tool_use",
            "tool_result",
            "assistant",
            "idle"
        ]
    );
    let kernel = if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        "Linux"
    };
    match &events[3] {
        EventKind::ToolResult {
            content, is_error, ..
        } => assert!(
            !is_error && content.contains(&format!("kernel={kernel}")),
            "{content}"
        ),
        e => panic!("{e:?}"),
    }
    match &events[4] {
        EventKind::Assistant { text } => {
            assert!(text.contains(&format!("kernel={kernel}")), "{text}")
        }
        e => panic!("{e:?}"),
    }

    // What the model was given: the system prompt, the six tools from MCP, and the tool result
    // as a `tool` message.
    let seen = w.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0]["messages"][0]["content"],
        format!("{SYSTEM_PROMPT} The sandbox has no network access.")
    );
    let tools: Vec<&str> = seen[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["bash", "read", "write", "edit", "glob", "grep"]);
    assert_eq!(seen[0]["think"], false);
    let last = seen[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(
        (last["role"].as_str(), last["tool_name"].as_str()),
        (Some("tool"), Some("bash"))
    );

    // The history replays for a late subscriber, from any point.
    let mut replay = w.agent.events(&session.id, 0).await.unwrap();
    let first = replay
        .next_within(Duration::from_secs(5))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(first.kind, EventKind::Session { .. }) && first.seq == 1);

    w.agent.delete_session(&session.id).await.unwrap();
    assert!(w.agent.list_sessions().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_turn_limit_stops_a_model_that_never_answers() {
    let w = world("looping", 2).await;
    let session = w.agent.create_session(None).await.unwrap();
    let events = run_turn(&w, &session.id, "loop forever").await;
    let tool_uses = events
        .iter()
        .filter(|e| matches!(e, EventKind::ToolUse { .. }))
        .count();
    assert_eq!(tool_uses, 2);
    assert!(events.iter().any(|e| matches!(e, EventKind::Error { message } if message.contains("stopped after 2 tool rounds"))), "{events:?}");
    assert!(matches!(
        events.last(),
        Some(EventKind::Status { state: State::Idle })
    ));
    // After the limit the session takes messages again, and the next turn gets its own limit.
    let again = run_turn(&w, &session.id, "and again").await;
    assert!(
        matches!(&again[0], EventKind::User { text } if text == "and again"),
        "{again:?}"
    );
    assert_eq!(
        again
            .iter()
            .filter(|e| matches!(e, EventKind::ToolUse { .. }))
            .count(),
        2
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_message_during_a_turn_is_refused() {
    let w = world("looping", 3).await;
    let session = w.agent.create_session(None).await.unwrap();
    w.agent.send(&session.id, "first").await.unwrap();
    let err = w
        .agent
        .send(&session.id, "second")
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("409"), "{err}");
}

/// Read events until a `closed` event, returning its reason.
async fn closed_reason(w: &World, session: &str) -> String {
    let mut events = w.agent.events(session, 0).await.unwrap();
    while let Some(e) = events.next_within(Duration::from_secs(20)).await.unwrap() {
        if let EventKind::Closed { reason } = e.kind {
            return reason;
        }
    }
    panic!("stream ended without a closed event")
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_sessions_are_closed_and_their_sandbox_released() {
    let w = world_with("scripted", 12, Duration::from_millis(200)).await;
    let session = w.agent.create_session(None).await.unwrap();
    let mut events = w.agent.events(&session.id, 0).await.unwrap();
    assert!(w.loop_.reap_once().await.is_empty(), "not idle yet");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(w.loop_.reap_once().await, vec![session.id.clone()]);

    // Subscribers see why, and the dispatcher session (the sandbox) is gone too.
    let mut reason = None;
    while let Some(e) = events.next_within(Duration::from_secs(5)).await.unwrap() {
        if let EventKind::Closed { reason: r } = e.kind {
            reason = Some(r);
            break;
        }
    }
    assert_eq!(reason.as_deref(), Some("idle timeout"));
    // The sandbox is released; the session stays, closed, with its history.
    assert!(w.control.list_sessions().await.unwrap().is_empty());
    let listed = w.agent.list_sessions().await.unwrap();
    assert!(
        listed.len() == 1 && !listed[0].active && listed[0].sandbox.is_empty(),
        "{listed:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_sandbox_the_dispatcher_ended_is_closed_on_the_next_turn() {
    let w = world("scripted", 12).await;
    let session = w.agent.create_session(None).await.unwrap();
    // The sandbox dies; the dispatcher's reaper ends the session after two failed checks.
    w.sandboxes.kill_fake(&session.sandbox);
    w.dispatcher.reap_once().await;
    assert_eq!(w.dispatcher.reap_once().await.len(), 1);

    w.agent.send(&session.id, "what kernel?").await.unwrap();
    let reason = closed_reason(&w, &session.id).await;
    assert!(reason.contains("ended this session's sandbox"), "{reason}");
    let listed = w.agent.list_sessions().await.unwrap();
    assert!(listed.len() == 1 && !listed[0].active, "{listed:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_left_by_a_previous_agent_loop_are_deleted_at_startup() {
    let w = world("scripted", 12).await;
    // Two dispatcher sessions this client owns but the (new) agent loop does not know.
    w.control.create_session(None).await.unwrap();
    w.control.create_session(None).await.unwrap();
    assert_eq!(w.loop_.delete_orphaned_sessions().await.unwrap(), 2);
    assert!(w.control.list_sessions().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn named_workspaces_pass_through_with_the_dispatchers_refusals() {
    let w = world("scripted", 12).await;
    let session = w.agent.create_session(Some("proj")).await.unwrap();
    assert_eq!(session.workspace.as_deref(), Some("proj"));
    run_turn(&w, &session.id, "what kernel?").await;
    // The model is told that /workspace persists.
    let system = w.seen.lock().unwrap()[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        system.starts_with(SYSTEM_PROMPT) && system.contains("persistent workspace \"proj\""),
        "{system}"
    );

    // The dispatcher's refusals keep their status: busy 409, bad name 400.
    let busy = w.agent.create_session(Some("proj")).await.unwrap_err();
    assert!(format!("{busy:#}").contains("HTTP 409"), "{busy:#}");
    let bad = w.agent.create_session(Some("No/Such")).await.unwrap_err();
    assert!(format!("{bad:#}").contains("HTTP 400"), "{bad:#}");

    let listed = w.agent.list_workspaces().await.unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|w| (w.name.as_str(), w.in_use))
            .collect::<Vec<_>>(),
        [("proj", true)]
    );
    let refused = w.agent.delete_workspace("proj").await.unwrap_err();
    assert!(format!("{refused:#}").contains("HTTP 409"), "{refused:#}");

    w.agent.delete_session(&session.id).await.unwrap();
    assert!(!w.agent.list_workspaces().await.unwrap()[0].in_use);
    w.agent.delete_workspace("proj").await.unwrap();
    assert!(w.agent.list_workspaces().await.unwrap().is_empty());
    let gone = w.agent.delete_workspace("proj").await.unwrap_err();
    assert!(format!("{gone:#}").contains("HTTP 404"), "{gone:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn callers_must_authenticate_and_see_only_their_own_sessions() {
    let w = world("scripted", 12).await;
    let as_ = |t: &str| AgentClient::new(&w.agent_url).with_token(AgentToken::Static(t.into()));
    let ada_session = w.agent.create_session(Some("ada-notes")).await.unwrap();

    // No token, an unknown token, and a valid token of an account not on the list.
    for (client, want) in [
        (AgentClient::new(&w.agent_url), "401"),
        (as_("forged"), "401"),
        (as_("stranger-token"), "403"),
    ] {
        let err = client.list_sessions().await.unwrap_err();
        assert!(format!("{err:#}").contains(want), "{want}: {err:#}");
    }
    // The health probe stays open.
    assert_eq!(
        reqwest::get(format!("{}/healthz", w.agent_url))
            .await
            .unwrap()
            .status(),
        200
    );

    // Bob is authenticated, but Ada's session and workspace do not exist for him.
    let bob = as_("bob-token");
    assert!(bob.list_sessions().await.unwrap().is_empty());
    let err = bob.send(&ada_session.id, "hi").await.unwrap_err();
    assert!(format!("{err:#}").contains("404"), "{err:#}");
    assert!(bob.events(&ada_session.id, 0).await.is_err());
    assert!(bob.delete_session(&ada_session.id).await.is_err());
    assert!(bob.list_workspaces().await.unwrap().is_empty());
    // Ada's workspace belongs to Ada at the dispatcher too, not to the agent loop.
    let at_dispatcher = w.control.acting_for(ADA).list_workspaces().await.unwrap();
    assert_eq!(at_dispatcher.len(), 1);
    assert!(
        w.control
            .acting_for(BOB)
            .list_workspaces()
            .await
            .unwrap()
            .is_empty()
    );

    assert_eq!(w.agent.list_sessions().await.unwrap().len(), 1);
    w.agent.delete_session(&ada_session.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_survive_a_restart_and_continue_with_their_history() {
    let db_dir = tempfile::tempdir().unwrap();
    let db = db_dir.path().join("sessions.db");
    let w = world_full("scripted", 12, Duration::from_secs(3600), Some(&db)).await;
    let session = w.agent.create_session(Some("journal")).await.unwrap();
    let first = run_turn(&w, &session.id, "what kernel?").await;
    assert!(
        first
            .iter()
            .any(|e| matches!(e, EventKind::Assistant { .. }))
    );
    let before = w.agent.list_sessions().await.unwrap()[0].events;
    w.store.flush();

    // A new agent loop process on the same file: the session is back, closed, with every event.
    let (store, stored) = Store::open(&db).unwrap();
    let restarted = Agent::new(
        Some(model_client(&w.ollama_url, Api::Ollama, "scripted", None)),
        ControlClient::new(w.control_url.clone(), "loop"),
        Config::default(),
        store,
        stored,
    );
    // It deletes the dispatcher session its predecessor left, as at a real startup.
    assert_eq!(restarted.delete_orphaned_sessions().await.unwrap(), 1);
    let listed = restarted.list(ADA).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, session.id);
    assert!(!listed[0].active);
    assert_eq!(listed[0].events, before);
    assert_eq!(listed[0].title.as_deref(), Some("what kernel?"));
    assert!(restarted.list(BOB).await.is_empty());

    // A new message continues it: a new sandbox on the same workspace, and the model gets the
    // earlier conversation too.
    let (history, mut rx) = restarted.subscribe(&session.id, ADA, before).await.unwrap();
    assert!(history.is_empty());
    restarted
        .send(&session.id, ADA, "just answer".into())
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Ok(Ok(e)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        let idle = matches!(e.kind, EventKind::Status { state: State::Idle });
        got.push(e.kind);
        if idle {
            break;
        }
    }
    assert!(
        matches!(&got[0], EventKind::Session { workspace: Some(ws), sandbox_session: Some(_), .. } if ws == "journal"),
        "{got:?}"
    );
    assert!(
        got.iter().any(
            |e| matches!(e, EventKind::Assistant { text } if text == "I was sent 2 user messages")
        ),
        "{got:?}"
    );
    assert!(restarted.list(ADA).await[0].active);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_web_ui_shows_only_the_callers_sessions_and_refuses_cross_site_posts() {
    let w = world("scripted", 12).await;
    let session = w.agent.create_session(None).await.unwrap();
    run_turn(&w, &session.id, "what kernel?").await;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let get = |token: &str, path: &str| {
        http.get(format!("{}{path}", w.agent_url))
            .bearer_auth(token)
            .send()
    };

    // Ada's list shows her session by its first message; Bob's does not.
    let page = get("ada-token", "/ui/sessions").await.unwrap();
    assert_eq!(page.status(), 200);
    let csp = page.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        csp.contains("script-src 'self'") && csp.contains("frame-ancestors 'none'"),
        "{csp}"
    );
    let html = page.text().await.unwrap();
    assert!(
        html.contains("what kernel?") && html.contains(&session.id),
        "{html}"
    );
    let html = get("bob-token", "/ui/sessions")
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!html.contains(&session.id));
    assert_eq!(
        get("bob-token", &format!("/ui/sessions/{}", session.id))
            .await
            .unwrap()
            .status(),
        404
    );
    // No token, no page.
    assert_eq!(
        http.get(format!("{}/ui/sessions", w.agent_url))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );

    // The session page has every event, tool output escaped as text.
    let html = get("ada-token", &format!("/ui/sessions/{}", session.id))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        html.contains("$ echo kernel=$(uname -s)") && html.contains("The sandbox said"),
        "{html}"
    );
    assert!(!html.contains("<script>") || html.contains("src=\"/ui/app.js\""));

    // A form post from another site is refused; from the page itself it is accepted.
    let post = |site: &str| {
        http.post(format!(
            "{}/ui/sessions/{}/messages",
            w.agent_url, session.id
        ))
        .bearer_auth("ada-token")
        .header("sec-fetch-site", site)
        .header("content-type", "application/x-www-form-urlencoded")
        .body("text=what+kernel%3F")
        .send()
    };
    assert_eq!(post("cross-site").await.unwrap().status(), 403);
    let ok = post("same-origin").await.unwrap();
    assert_eq!(ok.status(), 303);
    assert_eq!(
        ok.headers()["location"],
        format!("/ui/sessions/{}", session.id)
    );

    // The live stream sends rendered HTML, starting after the given event.
    let mut stream = get(
        "ada-token",
        &format!("/ui/sessions/{}/stream?after=1", session.id),
    )
    .await
    .unwrap();
    let mut text = String::new();
    while !text.contains("data:") {
        text.push_str(&String::from_utf8_lossy(
            &stream.chunk().await.unwrap().unwrap(),
        ));
    }
    assert!(
        text.contains("id: 2") && text.contains("class=\"ev"),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn any_mcp_client_of_a_person_gets_a_sandbox_through_the_agent_loop() {
    let w = world("scripted", 12).await;
    // A standard MCP client, authenticated as Ada at the agent loop's /v1/mcp.
    let ada = ControlClient::new(w.agent_url.clone(), "ada-token");
    let mcp = ada.mcp_fixed(Some("tools")).await.unwrap();
    let (out, is_error) = mcp
        .call("bash", json!({"command": "echo kernel=$(uname -s)"}))
        .await
        .unwrap();
    assert!(!is_error && out.contains("kernel="), "{out}");
    // At the dispatcher the sandbox and its workspace belong to Ada, not to the agent loop.
    let at_dispatcher = w.control.acting_for(ADA).list_sessions().await.unwrap();
    assert_eq!(at_dispatcher.len(), 1);
    assert_eq!(
        w.control
            .acting_for(ADA)
            .list_workspaces()
            .await
            .unwrap()
            .len(),
        1
    );

    // Bob cannot use Ada's MCP session; no token is no entry.
    let http = reqwest::Client::new();
    let url = format!("{}/v1/mcp", w.agent_url);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let bob = http
        .post(&url)
        .bearer_auth("bob-token")
        .header("accept", "application/json, text/event-stream")
        .header("mcp-session-id", &at_dispatcher[0])
        .json(&ping)
        .send()
        .await
        .unwrap();
    assert_eq!(bob.status(), 404);
    assert_eq!(
        http.post(&url).json(&ping).send().await.unwrap().status(),
        401
    );

    // Deleting the MCP session releases the sandbox; the named workspace stays.
    let deleted = http
        .delete(&url)
        .bearer_auth("ada-token")
        .header("mcp-session-id", &at_dispatcher[0])
        .send()
        .await
        .unwrap();
    assert_eq!(deleted.status(), 204);
    assert!(
        w.control
            .acting_for(ADA)
            .list_sessions()
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        w.control
            .acting_for(ADA)
            .list_workspaces()
            .await
            .unwrap()
            .len(),
        1
    );
    let _ = mcp.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_model_turns_are_refused_at_once_but_mcp_and_the_lists_work() {
    let w = world("none", 12).await;

    // A new session and a message are refused with 503, before any sandbox is claimed.
    let started = std::time::Instant::now();
    let err = w.agent.create_session(None).await.unwrap_err().to_string();
    assert!(
        err.contains("503") && err.contains("no model configured"),
        "{err}"
    );
    let err = w
        .agent
        .send("no-such-session", "hello")
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("503"), "{err}");
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        w.control
            .acting_for(ADA)
            .list_sessions()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(w.seen.lock().unwrap().is_empty(), "the model was called");

    // The lists answer; the UI shows the notice instead of the prompt forms.
    assert!(w.agent.list_sessions().await.unwrap().is_empty());
    let page = reqwest::Client::new()
        .get(format!("{}/ui/sessions", w.agent_url))
        .bearer_auth("ada-token")
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    let html = page.text().await.unwrap();
    assert!(
        html.contains("id=\"no-model\"") && !html.contains("action=\"/ui/sessions\""),
        "{html}"
    );

    // An MCP client still gets a gVisor sandbox's tools through the agent loop.
    let mcp = ControlClient::new(w.agent_url.clone(), "ada-token")
        .mcp_fixed(None)
        .await
        .unwrap();
    let (out, is_error) = mcp
        .call("bash", json!({"command": "echo ok-$((6*7))"}))
        .await
        .unwrap();
    assert!(!is_error && out.contains("ok-42"), "{out}");
}

/// Egress profiles (ADR-0035) through the agent loop: listed, chosen at creation, kept in the
/// session (and its events and list entry), told to the model with their hosts; an unknown
/// profile is refused with the dispatcher's 400 and leaves no session behind.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_keeps_the_egress_profile_it_was_created_with() {
    let w = world("scripted", 12).await;
    let names: Vec<_> = w
        .agent
        .egress_profiles()
        .await
        .unwrap()
        .into_iter()
        .map(|p| (p.name, p.hosts.len()))
        .collect();
    assert_eq!(
        names,
        [("none".to_string(), 0), ("packages".to_string(), 2)]
    );

    let bad = w
        .agent
        .create_session_with(None, Some("pakages"))
        .await
        .unwrap_err();
    assert!(format!("{bad:#}").contains("HTTP 400"), "{bad:#}");
    assert!(w.agent.list_sessions().await.unwrap().is_empty());

    let session = w
        .agent
        .create_session_with(None, Some("packages"))
        .await
        .unwrap();
    assert_eq!(session.egress, "packages");
    let listed = w.agent.list_sessions().await.unwrap();
    assert_eq!(listed[0].egress, "packages");
    let at_dispatcher = w.dispatcher.list(LOOP_SA).await;
    assert_eq!(at_dispatcher[0].egress, "packages");
    run_turn(&w, &session.id, "what kernel?").await;
    let system = w.seen.lock().unwrap()[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        system.starts_with(SYSTEM_PROMPT)
            && system.contains("egress profile \"packages\"")
            && system.contains("pypi.org, registry.npmjs.org"),
        "{system}"
    );
    let mut events = w.agent.events(&session.id, 0).await.unwrap();
    let first = events.next().await.unwrap().unwrap();
    assert!(
        matches!(&first.kind, EventKind::Session { egress: Some(e), .. } if e == "packages"),
        "{first:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_pushed_into_the_callers_workspace_and_no_one_elses() {
    use sandbox_protocol::archive;
    let w = world("none", 12).await;
    let as_ = |t: &str| AgentClient::new(&w.agent_url).with_token(AgentToken::Static(t.into()));
    let local = tempfile::tempdir().unwrap();
    std::fs::write(local.path().join("data.csv"), "a,b\n1,2\n").unwrap();
    let (bytes, _) = archive::pack(local.path(), &[]).unwrap();

    // Refused before a sandbox is claimed: no token, an archive over the cap.
    let err = AgentClient::new(&w.agent_url)
        .push_workspace("proj", bytes.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("401"), "{err:#}");
    let err = w
        .agent
        .push_workspace("proj", vec![0; archive::ARCHIVE_MAX_BYTES + 1])
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("413"), "{err:#}");

    // Ada's push lands in her workspace, through the dispatcher and the sandbox.
    let summary = w.agent.push_workspace("proj", bytes.clone()).await.unwrap();
    assert!(summary.contains("unpacked 1 file"), "{summary}");
    assert_eq!(
        std::fs::read_to_string(w._dir.path().join("workspace/data.csv")).unwrap(),
        "a,b\n1,2\n"
    );
    let listed = w.agent.list_workspaces().await.unwrap();
    assert_eq!(listed[0].name, "proj");
    assert!(!listed[0].in_use, "the transfer session ended");

    // Bob may neither read nor write it.
    let bob = as_("bob-token");
    let err = bob.pull_workspace("proj", &[]).await.unwrap_err();
    assert!(format!("{err:#}").contains("404"), "{err:#}");
    let err = bob.push_workspace("proj", bytes).await.unwrap_err();
    assert!(format!("{err:#}").contains("403"), "{err:#}");
}

/// The OpenAI dialect (ADR-0039): the same turn through a strict `/v1/chat/completions`, with the
/// key, string arguments, and the result naming the call the model made.
#[tokio::test(flavor = "multi_thread")]
async fn the_openai_dialect_runs_the_same_turn() {
    let w = world_api(
        Api::OpenAi,
        Some(KEY),
        "scripted",
        12,
        Duration::from_secs(3600),
        None,
    )
    .await;
    let session = w.agent.create_session(None).await.unwrap();
    let events = run_turn(&w, &session.id, "what kernel?").await;
    let kernel = if cfg!(target_os = "macos") {
        "Darwin"
    } else {
        "Linux"
    };
    assert!(
        events.iter().any(|e| matches!(e, EventKind::ToolResult { content, is_error: false, .. } if content.contains(&format!("kernel={kernel}")))),
        "{events:?}"
    );
    assert!(
        events.iter().any(|e| matches!(e, EventKind::Assistant { text } if text.contains(&format!("kernel={kernel}")))),
        "{events:?}"
    );
    let seen = w.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].get("think").is_none() && seen[0].get("options").is_none());
    assert_eq!(seen[0]["tools"].as_array().unwrap().len(), 6);
    let call = &seen[1]["messages"].as_array().unwrap()[2];
    assert_eq!(call["tool_calls"][0]["id"], "call_1_0", "{call}");
    assert_eq!(
        call["tool_calls"][0]["function"]["arguments"],
        json!(json!({"command": "echo kernel=$(uname -s)"}).to_string())
    );
    let last = seen[1]["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(last["tool_call_id"], "call_1_0", "{last}");
    assert!(last.get("tool_name").is_none());
}

/// A wrong or missing key is the server's 401, shown as the turn's error; nothing runs.
#[tokio::test(flavor = "multi_thread")]
async fn the_openai_dialect_reports_a_refused_key() {
    for key in [Some("wrong-key"), None] {
        let w = world_api(
            Api::OpenAi,
            key,
            "scripted",
            12,
            Duration::from_secs(3600),
            None,
        )
        .await;
        let session = w.agent.create_session(None).await.unwrap();
        let events = run_turn(&w, &session.id, "what kernel?").await;
        assert!(
            events.iter().any(|e| matches!(e, EventKind::Error { message } if message.contains("401") && message.contains("invalid api key"))),
            "{key:?}: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, EventKind::ToolUse { .. })),
            "{events:?}"
        );
    }
}

/// A session stored while the agent loop spoke Ollama's API (tool calls without ids) continues
/// over the OpenAI dialect: the strict server accepts the history with ids made up for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_from_the_ollama_dialect_continues_over_openai() {
    let db_dir = tempfile::tempdir().unwrap();
    let db = db_dir.path().join("sessions.db");
    let w = world_full("scripted", 12, Duration::from_secs(3600), Some(&db)).await;
    let session = w.agent.create_session(None).await.unwrap();
    let first = run_turn(&w, &session.id, "what kernel?").await;
    assert!(first.iter().any(|e| matches!(e, EventKind::ToolUse { .. })));
    let before = w.agent.list_sessions().await.unwrap()[0].events;
    w.store.flush();

    let (store, stored) = Store::open(&db).unwrap();
    let restarted = Agent::new(
        Some(model_client(
            &w.ollama_url,
            Api::OpenAi,
            "scripted",
            Some(KEY),
        )),
        ControlClient::new(w.control_url.clone(), "loop"),
        Config::default(),
        store,
        stored,
    );
    restarted.delete_orphaned_sessions().await.unwrap();
    let (_, mut rx) = restarted.subscribe(&session.id, ADA, before).await.unwrap();
    restarted
        .send(&session.id, ADA, "just answer".into())
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Ok(Ok(e)) = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        let idle = matches!(e.kind, EventKind::Status { state: State::Idle });
        got.push(e.kind);
        if idle {
            break;
        }
    }
    assert!(
        got.iter().any(
            |e| matches!(e, EventKind::Assistant { text } if text == "I was sent 2 user messages")
        ),
        "{got:?}"
    );
    let last = w.seen.lock().unwrap().last().cloned().unwrap();
    let ids: Vec<&str> = last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["tool_call_id"].as_str())
        .collect();
    assert!(
        !ids.is_empty() && ids.iter().all(|id| id.starts_with("call_")),
        "{last}"
    );
}
