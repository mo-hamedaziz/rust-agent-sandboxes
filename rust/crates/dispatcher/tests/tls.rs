//! The dispatcher over TLS (ADR-0023), in-process: a test CA and server certificate from rcgen,
//! the real relay and executor trusting only that CA, and the MCP client doing the same.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use dispatcher::api;
use dispatcher::auth::{Authenticator, Caller, Policy};
use dispatcher::client::{ControlClient, Lifecycle};
use dispatcher::sandboxes::Sandboxes;
use dispatcher::sessions::{Limits, Sessions};
use dispatcher::tls::{self, ReloadingCert, TlsListener};
use rcgen::{CertificateParams, DnType, IsCa, Issuer, KeyPair};
use sandbox_worker::{executor, relay, workspace::Workspace};
use serde_json::json;

const SANDBOX_SA: &str = "system:serviceaccount:agent-sandboxes:sandbox";
const LOOP_SA: &str = "system:serviceaccount:agent-control:agent-loop";

/// A CA (PEM) and a `localhost` server certificate (chain PEM, key PEM) it signed.
fn pki(cn: &str) -> (String, String, String) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name.push(DnType::CommonName, cn);
    ca.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_string()])
        .unwrap()
        .signed_by(&key, &issuer)
        .unwrap();
    (ca_cert.pem(), leaf.pem(), key.serialize_pem())
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_calls_run_over_tls_and_untrusted_or_plain_clients_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, body: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, body).unwrap();
        p
    };
    let (ca, chain, key) = pki("test CA");
    let ca_file = file("ca.crt", &ca);
    let cert_file = file("tls.crt", &chain);
    let key_file = file("tls.key", &key);

    let tokens: HashMap<String, Caller> = [
        ("loop", LOOP_SA, None),
        ("pod0", SANDBOX_SA, Some("fake-0")),
    ]
    .into_iter()
    .map(|(t, u, pod)| {
        (
            t.to_string(),
            Caller {
                username: u.into(),
                pod_name: pod.map(Into::into),
                pod_uid: None,
                on_behalf: None,
            },
        )
    })
    .collect();
    let auth = Authenticator::Static(Arc::new(tokens));
    let sessions = Sessions::new(Sandboxes::fake(), Limits::default());
    let cert = ReloadingCert::load(&cert_file, &key_file).unwrap();
    let config = tls::server_config(cert.clone()).unwrap();

    let sandbox_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let control_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sandbox_port = sandbox_tcp.local_addr().unwrap().port();
    let control_port = control_tcp.local_addr().unwrap().port();
    let sandbox_app = api::sandbox_router(
        sessions.clone(),
        Policy {
            authenticator: auth.clone(),
            allowed_users: Arc::new(vec![SANDBOX_SA.into()]),
            require_pod: true,
            delegating_users: Arc::new(vec![]),
        },
    );
    let control_app = api::control_router(
        sessions,
        Policy {
            authenticator: auth,
            allowed_users: Arc::new(vec![LOOP_SA.into()]),
            require_pod: false,
            delegating_users: Arc::new(vec![LOOP_SA.into()]),
        },
        dispatcher::profiles::Profiles::none_only(),
    );
    let l = TlsListener::new(sandbox_tcp, config.clone()).unwrap();
    tokio::spawn(async move { axum::serve(l, sandbox_app).await.unwrap() });
    let l = TlsListener::new(control_tcp, config).unwrap();
    tokio::spawn(async move { axum::serve(l, control_app).await.unwrap() });

    // The sandbox: relay trusting only the test CA.
    let workspace = dir.path().join("ws");
    std::fs::create_dir(&workspace).unwrap();
    let listener = executor::bind("127.0.0.1:0").await.unwrap();
    let executor_addr = listener.local_addr().unwrap().to_string();
    let ws = Workspace::new(&workspace).unwrap();
    tokio::spawn(async move { executor::serve(listener, ws).await.unwrap() });
    tokio::spawn(relay::run(relay::Config {
        dispatcher_url: format!("https://localhost:{sandbox_port}"),
        token_file: file("token", "pod0"),
        executor_addr,
        wait: Duration::from_secs(2),
        ca_file: Some(ca_file.clone()),
        egress: None,
    }));

    let base = format!("https://localhost:{control_port}");
    let control = ControlClient::with_ca(&base, "loop", Some(&ca_file)).unwrap();
    let session = control.create_session(None).await.unwrap();
    let mcp = control.mcp(&session, Lifecycle::Stateless).await.unwrap();
    let (text, is_error) = mcp
        .call("bash", json!({"command": "echo over tls"}))
        .await
        .unwrap();
    assert!(!is_error && text.contains("over tls"), "{text}");
    mcp.close().await.unwrap();

    // Refused: a client trusting another CA, and plain HTTP to the TLS port.
    let (other_ca, _, _) = pki("other CA");
    let other = file("other.crt", &other_ca);
    let wrong = ControlClient::with_ca(&base, "loop", Some(&other)).unwrap();
    let err = wrong.list_sessions().await.unwrap_err();
    assert!(
        format!("{err:?}").to_lowercase().contains("certificate"),
        "{err:?}"
    );
    let plain = ControlClient::new(format!("http://localhost:{control_port}"), "loop");
    assert!(plain.list_sessions().await.is_err());

    // A renewed certificate (here: from a new CA) is served without a restart.
    assert!(!cert.reload().unwrap(), "unchanged files are not a change");
    let (ca2, chain2, key2) = pki("renewed CA");
    let ca2_file = file("ca2.crt", &ca2);
    file("tls.crt", &chain2);
    file("tls.key", &key2);
    assert!(cert.reload().unwrap());
    let renewed = ControlClient::with_ca(&base, "loop", Some(&ca2_file)).unwrap();
    assert_eq!(
        renewed.list_sessions().await.unwrap(),
        vec![session.id.clone()]
    );
    // New connections get the new certificate; a fresh client trusting only the old CA fails.
    // (An existing connection keeps the certificate it was opened with.)
    let old_trust = ControlClient::with_ca(&base, "loop", Some(&ca_file)).unwrap();
    assert!(old_trust.list_sessions().await.is_err());
}
