//! Relay + executor end to end, against a fake dispatcher that speaks the sandbox protocol.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use sandbox_protocol::{BashInput, NEXT_PATH, RESULTS_PATH, Tool, ToolCall, ToolResult};
use sandbox_worker::{executor, relay, workspace::Workspace};
use tokio::sync::mpsc;

#[derive(Clone)]
struct Fake {
    queue: Arc<Mutex<Vec<ToolCall>>>,
    results: mpsc::UnboundedSender<ToolResult>,
}

fn authorized(headers: &HeaderMap) -> bool {
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer test-token")
}

async fn next(State(fake): State<Fake>, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let popped = fake.queue.lock().unwrap().pop();
    match popped {
        Some(call) => axum::Json(call).into_response(),
        None => {
            tokio::time::sleep(Duration::from_millis(200)).await;
            StatusCode::NO_CONTENT.into_response()
        }
    }
}

async fn results(
    State(fake): State<Fake>,
    headers: HeaderMap,
    axum::Json(result): axum::Json<ToolResult>,
) -> StatusCode {
    if !authorized(&headers) {
        return StatusCode::UNAUTHORIZED;
    }
    fake.results.send(result).unwrap();
    StatusCode::NO_CONTENT
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_call_flows_dispatcher_relay_executor_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let token_file = dir.path().join("token");
    std::fs::write(&token_file, "test-token\n").unwrap();

    // Executor.
    let ws = Workspace::new(&workspace).unwrap();
    let executor_listener = executor::bind("127.0.0.1:0").await.unwrap();
    let executor_addr = executor_listener.local_addr().unwrap().to_string();
    tokio::spawn(async move { executor::serve(executor_listener, ws).await.unwrap() });

    // Fake dispatcher with one queued call.
    let (tx, mut rx) = mpsc::unbounded_channel();
    let fake = Fake {
        queue: Arc::new(Mutex::new(vec![ToolCall {
            id: "call-1".into(),
            call: Tool::Bash(BashInput {
                command: "echo hello > f.txt && cat f.txt".into(),
                timeout_secs: None,
            }),
        }])),
        results: tx,
    };
    let app = Router::new()
        .route(NEXT_PATH, get(next))
        .route(RESULTS_PATH, post(results))
        .with_state(fake);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Relay.
    let relay = tokio::spawn(relay::run(relay::Config {
        dispatcher_url: format!("http://{addr}"),
        token_file,
        executor_addr,
        wait: Duration::from_secs(1),
        ca_file: None,
        egress: None,
    }));

    let result = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("result in time")
        .unwrap();
    relay.abort();
    assert_eq!(result.id, "call-1");
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "exit code: 0\n--- stdout ---\nhello\n");
    assert_eq!(
        std::fs::read_to_string(workspace.join("f.txt")).unwrap(),
        "hello\n"
    );
}
