//! Dispatcher + the real sandbox relay and executor + an MCP client, all in-process.
//! Kubernetes is replaced by a static token table and fake sandbox claims (pods fake-0, fake-1, ...).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dispatcher::api;
use dispatcher::auth::{Authenticator, Caller, Policy};
use dispatcher::client::{ControlClient, Lifecycle};
use dispatcher::profiles::Profiles;
use dispatcher::sandboxes::Sandboxes;
use dispatcher::sessions::{Limits, Sessions};
use sandbox_worker::{executor, relay, workspace::Workspace};
use serde_json::json;

const SANDBOX_SA: &str = "system:serviceaccount:agent-sandboxes:sandbox";
const LOOP_SA: &str = "system:serviceaccount:agent-control:agent-loop";
const OTHER_SA: &str = "system:serviceaccount:agent-control:someone-else";
const EGRESS_SA: &str = "system:serviceaccount:agent-egress:egress-proxy";

struct Harness {
    control: String,
    sandbox: String,
    _dir: tempfile::TempDir,
    dir: PathBuf,
}

fn caller(username: &str, pod: Option<&str>) -> Caller {
    Caller {
        username: username.into(),
        pod_name: pod.map(Into::into),
        pod_uid: None,
        on_behalf: None,
    }
}

async fn start() -> Harness {
    let tokens: HashMap<String, Caller> = [
        ("loop-token", caller(LOOP_SA, None)),
        ("other-token", caller(OTHER_SA, None)),
        ("egress-token", caller(EGRESS_SA, None)),
        ("pod0-token", caller(SANDBOX_SA, Some("fake-0"))),
        ("pod1-token", caller(SANDBOX_SA, Some("fake-1"))),
        ("pod2-token", caller(SANDBOX_SA, Some("fake-2"))),
        // a sandbox-account token that is not bound to a pod
        ("unbound-token", caller(SANDBOX_SA, None)),
    ]
    .into_iter()
    .map(|(t, c)| (t.to_string(), c))
    .collect();
    let auth = Authenticator::Static(Arc::new(tokens));
    let sessions = Sessions::new(Sandboxes::fake(), Limits::default());

    let sandbox_policy = Policy {
        authenticator: auth.clone(),
        allowed_users: Arc::new(vec![SANDBOX_SA.into()]),
        require_pod: true,
        delegating_users: Arc::new(vec![]),
    };
    let egress_policy = Policy {
        authenticator: auth.clone(),
        allowed_users: Arc::new(vec![EGRESS_SA.into()]),
        require_pod: false,
        delegating_users: Arc::new(vec![]),
    };
    let control_policy = Policy {
        authenticator: auth,
        allowed_users: Arc::new(vec![LOOP_SA.into(), OTHER_SA.into()]),
        require_pod: false,
        delegating_users: Arc::new(vec![LOOP_SA.into()]),
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    let profiles_file = path.join("profiles.json");
    std::fs::write(
        &profiles_file,
        r#"{"git": {"description": "Git hosts", "hosts": ["github.com", "*.gitlab.com"], "byte_cap": 5000}}"#,
    )
    .unwrap();
    let profiles = Profiles::from_file(&profiles_file);

    let sandbox_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let control_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sandbox = format!("http://{}", sandbox_listener.local_addr().unwrap());
    let control = format!("http://{}", control_listener.local_addr().unwrap());
    let s = sessions.clone();
    tokio::spawn(async move {
        axum::serve(sandbox_listener, api::sandbox_router(s, sandbox_policy))
            .await
            .unwrap()
    });
    tokio::spawn(async move {
        axum::serve(
            control_listener,
            api::control_router(sessions.clone(), control_policy, profiles.clone())
                .merge(api::egress_router(sessions, egress_policy, profiles)),
        )
        .await
        .unwrap()
    });

    Harness {
        control,
        sandbox,
        _dir: dir,
        dir: path,
    }
}

/// Start a sandbox (executor + relay) for one fake pod.
async fn start_sandbox(h: &Harness, pod: &str, token: &str) -> PathBuf {
    let workspace = h.dir.join(format!("{pod}-workspace"));
    start_sandbox_on(h, pod, token, workspace).await
}

/// Start a sandbox whose `/workspace` is `workspace`: sandboxes started on the same directory
/// stand for sessions, one after the other, on one named workspace's volume.
async fn start_sandbox_on(h: &Harness, pod: &str, token: &str, workspace: PathBuf) -> PathBuf {
    std::fs::create_dir_all(&workspace).unwrap();
    let token_file = h.dir.join(format!("{pod}-token"));
    std::fs::write(&token_file, token).unwrap();
    let listener = executor::bind("127.0.0.1:0").await.unwrap();
    let executor_addr = listener.local_addr().unwrap().to_string();
    let ws = Workspace::new(&workspace).unwrap();
    tokio::spawn(async move { executor::serve(listener, ws).await.unwrap() });
    tokio::spawn(relay::run(relay::Config {
        dispatcher_url: h.sandbox.clone(),
        token_file,
        executor_addr,
        wait: Duration::from_secs(5),
        ca_file: None,
        egress: None,
    }));
    workspace
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tool_calls_run_in_the_sessions_sandbox() {
    let h = start().await;
    // The relay starts long-polling before the session exists, like a warm sandbox.
    let workspace = start_sandbox(&h, "fake-0", "pod0-token").await;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let control = ControlClient::new(&h.control, "loop-token");
    let session = control.create_session(None).await.unwrap();
    assert_eq!(session.sandbox, "fake-0");

    for lifecycle in [Lifecycle::Stateless, Lifecycle::Legacy] {
        let mcp = control.mcp(&session, lifecycle).await.unwrap();
        let tools: Vec<String> = mcp
            .tools()
            .await
            .unwrap()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert_eq!(
            tools,
            ["bash", "read", "write", "edit", "glob", "grep"],
            "{lifecycle:?}"
        );

        let started = std::time::Instant::now();
        let (text, is_error) = mcp
            .call("bash", json!({"command": "echo hi from $(pwd)"}))
            .await
            .unwrap();
        assert!(!is_error, "{text}");
        assert!(
            text.contains(&format!(
                "hi from {}",
                workspace.canonicalize().unwrap().display()
            )),
            "{text}"
        );
        // The idle relay was woken by the new session instead of waiting out its long-poll.
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}",
            started.elapsed()
        );

        let (text, is_error) = mcp
            .call("write", json!({"path": "a.txt", "content": "x\n"}))
            .await
            .unwrap();
        assert!(!is_error, "{text}");
        let (text, is_error) = mcp
            .call("read", json!({"path": "/etc/passwd"}))
            .await
            .unwrap();
        assert!(is_error && text.contains("outside the workspace"), "{text}");
        let (text, is_error) = mcp.call("bash", json!({"cmd": "ls"})).await.unwrap();
        assert!(is_error && text.contains("invalid call to bash"), "{text}");
        mcp.close().await.unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.txt")).unwrap(),
        "x\n"
    );
    control.delete_session(&session.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_are_isolated() {
    let h = start().await;
    let ws0 = start_sandbox(&h, "fake-0", "pod0-token").await;
    let ws1 = start_sandbox(&h, "fake-1", "pod1-token").await;
    let control = ControlClient::new(&h.control, "loop-token");
    let a = control.create_session(None).await.unwrap();
    let b = control.create_session(None).await.unwrap();
    assert_eq!(
        (a.sandbox.as_str(), b.sandbox.as_str()),
        ("fake-0", "fake-1")
    );

    let mcp_a = control.mcp(&a, Lifecycle::Stateless).await.unwrap();
    let mcp_b = control.mcp(&b, Lifecycle::Stateless).await.unwrap();
    mcp_a
        .call("write", json!({"path": "secret.txt", "content": "only a"}))
        .await
        .unwrap();
    let (text, is_error) = mcp_b
        .call("read", json!({"path": "secret.txt"}))
        .await
        .unwrap();
    assert!(is_error, "session b must not see session a's files: {text}");
    assert!(ws0.join("secret.txt").exists() && !ws1.join("secret.txt").exists());

    // Another client cannot use or even see a's session.
    let other = ControlClient::new(&h.control, "other-token");
    assert!(other.mcp(&a, Lifecycle::Stateless).await.is_err());
    assert!(other.delete_session(&a.id).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn authentication_and_authorization() {
    let h = start().await;
    let http = dispatcher::tls::http_client(None).unwrap();
    let status = |r: reqwest::Response| r.status().as_u16();

    // control API
    let url = format!("{}/v1/sessions", h.control);
    assert_eq!(
        status(http.post(&url).send().await.unwrap()),
        401,
        "no token"
    );
    assert_eq!(
        status(http.post(&url).bearer_auth("bogus").send().await.unwrap()),
        401,
        "unknown token"
    );
    assert_eq!(
        status(
            http.post(&url)
                .bearer_auth("pod0-token")
                .send()
                .await
                .unwrap()
        ),
        403,
        "sandbox token on control API"
    );

    // sandbox API
    let next = format!("{}{}?wait=1", h.sandbox, sandbox_protocol::NEXT_PATH);
    assert_eq!(
        status(http.get(&next).send().await.unwrap()),
        401,
        "no token"
    );
    assert_eq!(
        status(
            http.get(&next)
                .bearer_auth("loop-token")
                .send()
                .await
                .unwrap()
        ),
        403,
        "control token on sandbox API"
    );
    assert_eq!(
        status(
            http.get(&next)
                .bearer_auth("unbound-token")
                .send()
                .await
                .unwrap()
        ),
        403,
        "token without pod"
    );
    assert_eq!(
        status(
            http.get(&next)
                .bearer_auth("pod0-token")
                .send()
                .await
                .unwrap()
        ),
        204,
        "idle sandbox, nothing to do"
    );

    // A sandbox cannot answer a call that is not its session's.
    let results = format!("{}{}", h.sandbox, sandbox_protocol::RESULTS_PATH);
    let forged = json!({"id": "not-a-call", "content": "x", "is_error": false});
    assert_eq!(
        status(
            http.post(&results)
                .bearer_auth("pod0-token")
                .json(&forged)
                .send()
                .await
                .unwrap()
        ),
        404
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_delegating_clients_act_for_people() {
    let h = start().await;
    let agent_loop = ControlClient::new(&h.control, "loop-token");
    let ada = agent_loop.acting_for("ada");
    let bob = agent_loop.acting_for("bob");
    let s = ada.create_session(None).await.unwrap();
    assert_eq!(ada.list_sessions().await.unwrap(), vec![s.id.clone()]);
    assert!(bob.list_sessions().await.unwrap().is_empty());
    assert!(!bob.session_exists(&s.id).await.unwrap());
    // Acting as itself, the agent loop reaches the sessions it created for people.
    assert_eq!(
        agent_loop.list_sessions().await.unwrap(),
        vec![s.id.clone()]
    );

    // A client that is not delegating may not name someone else.
    let other = ControlClient::new(&h.control, "other-token");
    let err = other.acting_for("ada").list_sessions().await.unwrap_err();
    assert!(format!("{err:#}").contains("403"), "{err:#}");
    assert!(other.list_sessions().await.unwrap().is_empty());
    agent_loop.delete_session(&s.id).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fixed_mcp_endpoint_gives_each_mcp_session_its_own_sandbox() {
    let h = start().await;
    let ws0 = start_sandbox(&h, "fake-0", "pod0-token").await;
    let ws1 = start_sandbox(&h, "fake-1", "pod1-token").await;
    let agent_loop = ControlClient::new(&h.control, "loop-token");
    let ada = agent_loop.acting_for("ada");

    // Two MCP clients, two sandboxes: a standard initialize, no session API.
    let a = ada.mcp_fixed(None).await.unwrap();
    let b = ada.mcp_fixed(None).await.unwrap();
    assert_eq!(a.tools().await.unwrap().len(), 6);
    let (out_a, _) = a.call("bash", json!({"command": "pwd"})).await.unwrap();
    let (out_b, _) = b.call("bash", json!({"command": "pwd"})).await.unwrap();
    let paths = [ws0.canonicalize().unwrap(), ws1.canonicalize().unwrap()];
    let in_a = paths
        .iter()
        .position(|p| out_a.contains(&p.display().to_string()));
    let in_b = paths
        .iter()
        .position(|p| out_b.contains(&p.display().to_string()));
    assert!(
        in_a.is_some() && in_b.is_some() && in_a != in_b,
        "{out_a} / {out_b}"
    );
    let sessions = ada.list_sessions().await.unwrap();
    assert_eq!(sessions.len(), 2);

    // Raw HTTP: another person cannot use Ada's MCP session id; requests without one must
    // initialize; there is no server-to-client stream.
    let http = reqwest::Client::new();
    let url = format!("{}/v1/mcp", h.control);
    let ping = json!({"jsonrpc": "2.0", "id": 9, "method": "ping"});
    let send = |person: &str, session: Option<&str>| {
        let mut r = http
            .post(&url)
            .bearer_auth("loop-token")
            .header("x-on-behalf-of", person)
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", "2025-06-18")
            .json(&ping);
        if let Some(s) = session {
            r = r.header("mcp-session-id", s);
        }
        r.send()
    };
    assert_eq!(send("bob", Some(&sessions[0])).await.unwrap().status(), 404);
    let own = send("ada", Some(&sessions[0])).await.unwrap();
    assert_eq!(own.status(), 200);
    assert_eq!(own.headers()["mcp-session-id"], sessions[0].as_str());
    assert_eq!(send("ada", None).await.unwrap().status(), 400);
    assert_eq!(
        http.get(&url)
            .bearer_auth("loop-token")
            .send()
            .await
            .unwrap()
            .status(),
        405
    );

    // Closing an MCP session releases its sandbox.
    a.close().await.unwrap();
    let deleted = http
        .delete(&url)
        .bearer_auth("loop-token")
        .header("x-on-behalf-of", "ada")
        .header("mcp-session-id", &sessions[1])
        .send()
        .await
        .unwrap();
    assert!(
        deleted.status() == 204 || deleted.status() == 404,
        "{}",
        deleted.status()
    );
    for _ in 0..50 {
        if ada.list_sessions().await.unwrap().len() < 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ada.list_sessions().await.unwrap().len() < 2);
    b.close().await.unwrap();
}

/// The egress proxy's lookup (ADR-0034): which session a sandbox pod belongs to. Only the egress
/// proxy may ask, and it may do nothing else on the control port.
#[tokio::test(flavor = "multi_thread")]
async fn egress_lookup_names_the_pods_session_for_the_egress_proxy_only() {
    let h = start().await;
    let egress = ControlClient::new(&h.control, "egress-token");
    // A warm sandbox has no session, so no egress.
    assert_eq!(
        egress.egress_session("fake-0", "uid-0").await.unwrap(),
        None
    );

    let owner = ControlClient::new(&h.control, "loop-token");
    let ada = owner.acting_for("ada");
    let created = ada.create_session(None).await.unwrap();
    let found = egress
        .egress_session(&created.sandbox, "uid-0")
        .await
        .unwrap()
        .expect("the claimed pod has a session");
    assert_eq!(found.session, created.id);
    assert_eq!(found.owner, "ada");
    assert_eq!(found.egress, "none");
    assert!(found.hosts.is_empty(), "no profile: no hosts");
    let other_pod = if created.sandbox == "fake-0" {
        "fake-1"
    } else {
        "fake-0"
    };
    assert_eq!(
        egress.egress_session(other_pod, "uid-1").await.unwrap(),
        None
    );

    // Nobody else may look pods up, and the egress proxy may not create sessions.
    let refused = owner.egress_session(&created.sandbox, "uid-0").await;
    assert!(format!("{:#}", refused.unwrap_err()).contains("403"));
    let refused = egress.create_session(None).await;
    assert!(format!("{:#}", refused.unwrap_err()).contains("403"));

    // Once the session ends, the pod has no egress any more.
    ada.delete_session(&created.id).await.unwrap();
    assert_eq!(
        egress
            .egress_session(&created.sandbox, "uid-0")
            .await
            .unwrap(),
        None
    );
}

/// Egress profiles (ADR-0035): a session is created with one by name; the egress proxy's lookup
/// returns its hosts and cap, read from the profiles file at that moment. Unknown names are
/// refused before any sandbox is claimed.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_gets_the_egress_profile_it_was_created_with() {
    let h = start().await;
    let egress = ControlClient::new(&h.control, "egress-token");
    let ada = ControlClient::new(&h.control, "loop-token").acting_for("ada");

    let names: Vec<_> = ada
        .egress_profiles()
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["git", "none"]);

    for bad in ["pakages", "Git", "../git"] {
        let refused = ada.create_session_with(None, Some(bad)).await.unwrap_err();
        let text = format!("{refused:#}");
        assert!(text.contains("400"), "{bad}: {text}");
    }
    assert!(
        ada.list_sessions().await.unwrap().is_empty(),
        "refused requests claim no sandbox"
    );

    let git = ada.create_session_with(None, Some("git")).await.unwrap();
    assert_eq!(git.egress, "git");
    let found = egress
        .egress_session(&git.sandbox, "uid-0")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.egress, "git");
    assert_eq!(found.hosts, ["github.com", "*.gitlab.com"]);
    assert_eq!(found.byte_cap, 5000);

    // The hosts are read again for every lookup: a change applies to running sessions.
    std::fs::write(
        h.dir.join("profiles.json"),
        r#"{"git": {"hosts": ["gitlab.com"]}}"#,
    )
    .unwrap();
    let found = egress
        .egress_session(&git.sandbox, "uid-0")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.hosts, ["gitlab.com"]);
    assert_eq!(found.byte_cap, dispatcher::profiles::DEFAULT_BYTE_CAP);

    // A profile removed from the file allows nothing.
    std::fs::write(h.dir.join("profiles.json"), "{}").unwrap();
    let found = egress
        .egress_session(&git.sandbox, "uid-0")
        .await
        .unwrap()
        .unwrap();
    assert!(found.hosts.is_empty());
    assert_eq!(found.byte_cap, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_pushed_into_a_workspace_and_pulled_back_out() {
    use sandbox_protocol::archive;
    let h = start().await;
    let volume = h.dir.join("proj-volume");
    // Each transfer is its own short session, on a new sandbox that mounts the same volume.
    for (pod, token) in [
        ("fake-0", "pod0-token"),
        ("fake-1", "pod1-token"),
        ("fake-2", "pod2-token"),
    ] {
        start_sandbox_on(&h, pod, token, volume.clone()).await;
    }
    let ada = ControlClient::new(&h.control, "loop-token").acting_for("ada");
    let other = ControlClient::new(&h.control, "other-token");

    let local = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(local.path().join("src")).unwrap();
    std::fs::write(local.path().join("src/main.py"), "print('hi')\n").unwrap();
    std::fs::write(local.path().join("notes.txt"), "keep\n").unwrap();
    std::os::unix::fs::symlink("/etc/passwd", local.path().join("passwd")).unwrap();
    // Links are left out when the folder is packed (agent-cli uses the same code).
    let (bytes, packed) = archive::pack(local.path(), &[]).unwrap();
    assert_eq!(packed.skipped, ["passwd (link)"]);

    let summary = ada.push_files("proj", bytes.clone()).await.unwrap();
    assert!(
        summary.contains("unpacked 2 files and 1 directory"),
        "{summary}"
    );
    assert_eq!(
        std::fs::read_to_string(volume.join("src/main.py")).unwrap(),
        "print('hi')\n"
    );
    // Refused before any sandbox is claimed: someone else's pull or push, an unknown workspace,
    // an archive over the cap.
    let err = format!("{:#}", other.pull_files("proj", &[]).await.unwrap_err());
    assert!(err.contains("404"), "{err}");
    let err = format!(
        "{:#}",
        other.push_files("proj", bytes.clone()).await.unwrap_err()
    );
    assert!(err.contains("403"), "{err}");
    let err = format!("{:#}", ada.pull_files("nope", &[]).await.unwrap_err());
    assert!(err.contains("404"), "{err}");
    let err = format!(
        "{:#}",
        ada.push_files("proj", vec![0; archive::ARCHIVE_MAX_BYTES + 1])
            .await
            .unwrap_err()
    );
    assert!(err.contains("413"), "{err}");

    // Files the session wrote come back with the pull; excluded paths do not.
    std::fs::write(volume.join("result.txt"), "42\n").unwrap();
    let (pulled, summary) = ada.pull_files("proj", &["notes.txt".into()]).await.unwrap();
    assert!(summary.starts_with("packed 2 files"), "{summary}");
    let back = tempfile::tempdir().unwrap();
    archive::unpack(&pulled, back.path()).unwrap();
    assert_eq!(
        std::fs::read_to_string(back.path().join("result.txt")).unwrap(),
        "42\n"
    );
    assert!(back.path().join("src/main.py").exists());
    assert!(!back.path().join("notes.txt").exists());

    // An archive that climbs out of the workspace is refused by the sandbox; nothing is written.
    let mut h2 = tar_header("../escape.txt");
    let evil = gzip_tar(&mut h2, b"x");
    let err = format!("{:#}", ada.push_files("proj", evil).await.unwrap_err());
    assert!(err.contains("400") && err.contains("climbs out"), "{err}");
    assert!(!h.dir.join("escape.txt").exists());
    assert!(
        ada.list_sessions().await.unwrap().is_empty(),
        "every transfer session ended"
    );
}

fn tar_header(path: &str) -> [u8; 512] {
    let mut h = [0u8; 512];
    h[..path.len()].copy_from_slice(path.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[124..136].copy_from_slice(b"00000000001\0");
    h[156] = b'0';
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

fn gzip_tar(header: &mut [u8; 512], data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut tar = header.to_vec();
    let mut block = data.to_vec();
    block.resize(512, 0);
    tar.extend(block);
    tar.extend([0u8; 1024]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).unwrap();
    gz.finish().unwrap()
}
