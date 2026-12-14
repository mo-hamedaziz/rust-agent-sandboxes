//! The egress path in-process (ADR-0034): a command's request goes to the real relay forwarder,
//! which adds the pod's token and passes it over TLS (a test CA from rcgen) to the real egress
//! proxy, which decides and connects to local upstream servers. Kubernetes and the dispatcher are
//! replaced by a static token table and a static pod -> session table.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dispatcher::auth::{Authenticator, Caller};
use dispatcher::tls::{ReloadingCert, server_config};
use egress_proxy::allow::AllowList;
use egress_proxy::{Config, Lookup, Proxy, SessionRef};
use rcgen::{CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SANDBOX_SA: &str = "system:serviceaccount:agent-sandboxes:sandbox";
const LOOP_SA: &str = "system:serviceaccount:agent-control:agent-loop";

/// A CA (PEM) and a `localhost` certificate (chain PEM, key PEM) it signed.
fn pki() -> (String, String, String) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.distinguished_name
        .push(DnType::CommonName, "egress test CA");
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

fn client_tls(ca: &str) -> tokio_rustls::TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca.as_bytes()) {
        roots.add(cert.unwrap()).unwrap();
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(config))
}

struct Harness {
    /// The relay's forwarder: where a sandbox command's proxy settings point.
    forwarder: SocketAddr,
    /// The egress proxy itself (TLS).
    proxy_port: u16,
    proxy: Arc<Proxy>,
    sessions: Arc<Mutex<HashMap<String, SessionRef>>>,
    tls_upstream: u16,
    http_upstream: u16,
    /// Upstream connections that received at least one byte.
    upstream_spoken_to: Arc<AtomicUsize>,
    http_heads: Arc<Mutex<Vec<String>>>,
    ca: String,
    _dir: tempfile::TempDir,
}

async fn start(cap: u64, allow_private: bool) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, body: &str| {
        let p = dir.path().join(name);
        std::fs::write(&p, body).unwrap();
        p
    };
    let (ca, chain, key) = pki();
    let ca_file = file("ca.crt", &ca);
    let cert = ReloadingCert::load(file("tls.crt", &chain), file("tls.key", &key)).unwrap();
    let tls = server_config(cert).unwrap();

    // Upstream servers on localhost: TLS echo (for CONNECT) and plain HTTP.
    let spoken = Arc::new(AtomicUsize::new(0));
    let tls_up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tls_upstream = tls_up.local_addr().unwrap().port();
    {
        let (acceptor, spoken) = (tokio_rustls::TlsAcceptor::from(tls.clone()), spoken.clone());
        tokio::spawn(async move {
            loop {
                let (tcp, _) = tls_up.accept().await.unwrap();
                let (acceptor, spoken) = (acceptor.clone(), spoken.clone());
                tokio::spawn(async move {
                    let mut first = [0u8; 1];
                    if !matches!(tcp.peek(&mut first).await, Ok(n) if n > 0) {
                        return;
                    }
                    spoken.fetch_add(1, Ordering::SeqCst);
                    let Ok(mut s) = acceptor.accept(tcp).await else {
                        return;
                    };
                    let mut buf = vec![0u8; 64 * 1024];
                    while let Ok(n) = s.read(&mut buf).await {
                        if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
    }
    let http_up = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_upstream = http_up.local_addr().unwrap().port();
    let http_heads = Arc::new(Mutex::new(Vec::new()));
    {
        let heads = http_heads.clone();
        tokio::spawn(async move {
            loop {
                let (mut tcp, _) = http_up.accept().await.unwrap();
                let heads = heads.clone();
                tokio::spawn(async move {
                    let (head, _) = sandbox_worker::egress::read_head(&mut tcp).await.unwrap();
                    heads.lock().unwrap().push(String::from_utf8(head).unwrap());
                    // Like many real servers and CDNs: a client that half-closes after its
                    // request gets no answer.
                    let mut probe = [0u8; 1];
                    let wait = Duration::from_millis(200);
                    if let Ok(Ok(0)) = tokio::time::timeout(wait, tcp.read(&mut probe)).await {
                        return;
                    }
                    let _ = tcp
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello")
                        .await;
                });
            }
        });
    }

    let caller = |user: &str, pod: Option<&str>| Caller {
        username: user.into(),
        pod_name: pod.map(Into::into),
        pod_uid: pod.map(|p| format!("{p}-uid")),
        on_behalf: None,
    };
    let tokens: HashMap<String, Caller> = [
        ("pod0", caller(SANDBOX_SA, Some("fake-0"))),
        ("pod1", caller(SANDBOX_SA, Some("fake-1"))),
        ("loop", caller(LOOP_SA, None)),
    ]
    .into_iter()
    .map(|(t, c)| (t.to_string(), c))
    .collect();
    let sessions = Arc::new(Mutex::new(HashMap::from([(
        "fake-0".to_string(),
        SessionRef {
            session: "s0".into(),
            owner: "ada".into(),
            egress: "test".into(),
            allow: AllowList::parse("localhost, *.allowed.test").unwrap(),
            byte_cap: cap,
        },
    )])));
    let proxy = Arc::new(Proxy::new(
        Config {
            sandbox_user: SANDBOX_SA.into(),
            tls_port: tls_upstream,
            http_port: http_upstream,
            allow_private,
            idle_timeout: Duration::from_secs(5),
        },
        Authenticator::Static(Arc::new(tokens)),
        Lookup::Static(sessions.clone()),
    ));
    let proxy_tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = proxy_tcp.local_addr().unwrap().port();
    tokio::spawn(egress_proxy::serve_tls(proxy_tcp, tls, proxy.clone()));

    // The relay's forwarder for pod fake-0.
    let fwd_tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let forwarder = fwd_tcp.local_addr().unwrap();
    tokio::spawn(sandbox_worker::egress::serve_on(
        fwd_tcp,
        sandbox_worker::egress::Config {
            listen: forwarder.to_string(),
            proxy_url: format!("https://localhost:{proxy_port}"),
            token_file: file("egress-token", "pod0\n"),
            ca_file,
        },
    ));

    Harness {
        forwarder,
        proxy_port,
        proxy,
        sessions,
        tls_upstream,
        http_upstream,
        upstream_spoken_to: spoken,
        http_heads,
        ca,
        _dir: dir,
    }
}

/// Status line of a response, and the stream positioned after its head.
async fn status_of(s: &mut (impl AsyncReadExt + Unpin)) -> String {
    let (head, _) = sandbox_worker::egress::read_head(s).await.unwrap();
    String::from_utf8(head)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string()
}

/// CONNECT through the forwarder, as `curl` with `https_proxy` would.
async fn connect(h: &Harness, target: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(h.forwarder).await.unwrap();
    s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let status = status_of(&mut s).await;
    (s, status)
}

/// A whole response (the proxy closes after it) to `head` sent through the forwarder.
async fn exchange(h: &Harness, head: &str) -> String {
    let mut s = TcpStream::connect(h.forwarder).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

/// A whole response to `head` sent straight to the egress proxy, as a command that skips the
/// relay would, with whatever `Proxy-Authorization` it likes.
async fn direct(h: &Harness, head: &str) -> String {
    let tcp = TcpStream::connect(("127.0.0.1", h.proxy_port))
        .await
        .unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let mut s = client_tls(&h.ca).connect(name, tcp).await.unwrap();
    s.write_all(head.as_bytes()).await.unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out).await;
    out
}

async fn echo_over_tls(
    h: &Harness,
    s: TcpStream,
    name: &str,
    msg: &[u8],
) -> std::io::Result<Vec<u8>> {
    let name = ServerName::try_from(name.to_string()).unwrap();
    let mut tls = client_tls(&h.ca).connect(name, s).await?;
    tls.write_all(msg).await?;
    let mut back = vec![0u8; msg.len()];
    tls.read_exact(&mut back).await?;
    Ok(back)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sessions_commands_reach_allowed_hosts_through_the_relay() {
    let h = start(1 << 20, true).await;

    let (s, status) = connect(&h, &format!("localhost:{}", h.tls_upstream)).await;
    assert_eq!(status, "HTTP/1.1 200 Connection established");
    assert_eq!(
        echo_over_tls(&h, s, "localhost", b"ping").await.unwrap(),
        b"ping"
    );

    // Plain HTTP: one request, rewritten for the host; the command's own proxy credentials and
    // hop-by-hop headers stay behind.
    let url = format!("http://LocalHost:{}/hello?x=1", h.http_upstream);
    let resp = exchange(
        &h,
        &format!("GET {url} HTTP/1.1\r\nHost: localhost\r\nProxy-Authorization: Bearer forged\r\nConnection: keep-alive\r\nAccept: */*\r\n\r\n"),
    )
    .await;
    assert!(
        resp.starts_with("HTTP/1.1 200 OK") && resp.ends_with("hello"),
        "{resp}"
    );
    let head = h.http_heads.lock().unwrap().pop().unwrap();
    assert!(
        head.starts_with("GET /hello?x=1 HTTP/1.1\r\nHost: localhost\r\n"),
        "{head}"
    );
    assert!(
        head.contains("accept: */*") && head.contains("Connection: close"),
        "{head}"
    );
    for gone in ["forged", "roxy-", "keep-alive"] {
        assert!(
            !head
                .to_ascii_lowercase()
                .contains(&gone.to_ascii_lowercase()),
            "{gone} in {head}"
        );
    }
    assert!(h.proxy.used("s0") > 0, "the session's bytes are counted");
}

#[tokio::test(flavor = "multi_thread")]
async fn everything_else_is_refused() {
    let h = start(1 << 20, true).await;
    let tls = h.tls_upstream;
    let ask = |token: Option<&str>, target: &str| {
        let auth = token
            .map(|t| format!("Proxy-Authorization: Bearer {t}\r\n"))
            .unwrap_or_default();
        format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n{auth}\r\n")
    };
    let localhost = format!("localhost:{tls}");

    // Straight to the proxy, without the relay: no token, or someone else's.
    let r = direct(&h, &ask(None, &localhost)).await;
    assert!(
        r.starts_with("HTTP/1.1 407") && r.contains("no egress token"),
        "{r}"
    );
    let r = direct(&h, &ask(Some("forged"), &localhost)).await;
    assert!(
        r.starts_with("HTTP/1.1 407") && r.contains("invalid egress token"),
        "{r}"
    );
    let r = direct(&h, &ask(Some("loop"), &localhost)).await;
    assert!(
        r.starts_with("HTTP/1.1 403") && r.contains("not a sandbox pod"),
        "{r}"
    );
    // A warm sandbox (no session) gets nothing; the same request with a session does (control).
    let r = direct(&h, &ask(Some("pod1"), &localhost)).await;
    assert!(
        r.starts_with("HTTP/1.1 403") && r.contains("no session"),
        "{r}"
    );
    let tcp = TcpStream::connect(("127.0.0.1", h.proxy_port))
        .await
        .unwrap();
    let name = ServerName::try_from("localhost").unwrap();
    let mut s = client_tls(&h.ca).connect(name, tcp).await.unwrap();
    s.write_all(ask(Some("pod0"), &localhost).as_bytes())
        .await
        .unwrap();
    assert_eq!(
        status_of(&mut s).await,
        "HTTP/1.1 200 Connection established"
    );

    // Through the relay: hosts, addresses and ports the list does not allow.
    let refused = |target: String, why: &'static str| {
        let h = &h;
        async move {
            let (_, status) = connect(h, &target).await;
            assert!(status.starts_with("HTTP/1.1 403"), "{target}: {status}");
            let r = exchange(h, &ask(None, &target)).await;
            assert!(r.contains(why), "{target}: {r}");
        }
    };
    refused(format!("example.com:{tls}"), "not on the allow-list").await;
    refused(format!("allowed.test:{tls}"), "not on the allow-list").await;
    refused(format!("127.0.0.1:{tls}"), "IP addresses are not allowed").await;
    refused(format!("localhost:{}", h.http_upstream), "port").await;
    let r = exchange(&h, &format!("GET http://localhost:{tls}/ HTTP/1.1\r\n\r\n")).await;
    assert!(
        r.starts_with("HTTP/1.1 403") && r.contains("plain HTTP to port"),
        "{r}"
    );
    let r = exchange(&h, "GET https://localhost/ HTTP/1.1\r\n\r\n").await;
    assert!(r.starts_with("HTTP/1.1 400"), "{r}");

    // An allowed CONNECT that carries TLS for another name, or no TLS at all, never reaches the
    // host: the proxy closes the tunnel before the first byte goes out.
    let before = h.upstream_spoken_to.load(Ordering::SeqCst);
    let (s, status) = connect(&h, &localhost).await;
    assert_eq!(status, "HTTP/1.1 200 Connection established");
    assert!(
        echo_over_tls(&h, s, "elsewhere.allowed.test", b"x")
            .await
            .is_err()
    );
    let (mut s, _) = connect(&h, &localhost).await;
    s.write_all(b"SSH-2.0-OpenSSH_9.9\r\n").await.unwrap();
    let mut rest = Vec::new();
    s.read_to_end(&mut rest).await.unwrap();
    assert!(rest.is_empty());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.upstream_spoken_to.load(Ordering::SeqCst), before);
    // Control: the right name is carried.
    let (s, _) = connect(&h, &localhost).await;
    assert!(echo_over_tls(&h, s, "localhost", b"x").await.is_ok());
    assert_eq!(h.upstream_spoken_to.load(Ordering::SeqCst), before + 1);

    // The session's profile is looked up for every connection: under `none`, the same host is
    // refused, and the reason names the profile.
    {
        let mut table = h.sessions.lock().unwrap();
        let s = table.get_mut("fake-0").unwrap();
        s.egress = "none".into();
        s.allow = AllowList::parse("").unwrap();
    }
    let (_, status) = connect(&h, &localhost).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");

    // When the session ends, its sandbox has no way out any more.
    h.sessions.lock().unwrap().clear();
    let (_, status) = connect(&h, &localhost).await;
    assert!(status.starts_with("HTTP/1.1 403"), "{status}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_byte_cap_cuts_a_session_off() {
    let cap = 64 * 1024;
    let h = start(cap, true).await;
    let (s, _) = connect(&h, &format!("localhost:{}", h.tls_upstream)).await;
    let name = ServerName::try_from("localhost").unwrap();
    let mut tls = client_tls(&h.ca).connect(name, s).await.unwrap();
    let chunk = vec![7u8; 8 * 1024];
    let mut echoed = 0usize;
    let mut back = vec![0u8; chunk.len()];
    for _ in 0..32 {
        if tls.write_all(&chunk).await.is_err() || tls.read_exact(&mut back).await.is_err() {
            break;
        }
        echoed += chunk.len();
    }
    assert!(echoed > 0, "some traffic passed before the cap");
    assert!(
        (echoed as u64) < cap,
        "cut before {cap} bytes, echoed {echoed}"
    );
    assert!(h.proxy.used("s0") <= cap);
    // The next connection of the session is refused outright.
    let r = exchange(
        &h,
        &format!(
            "CONNECT localhost:{0} HTTP/1.1\r\nHost: localhost:{0}\r\n\r\n",
            h.tls_upstream
        ),
    )
    .await;
    assert!(
        r.starts_with("HTTP/1.1 403") && r.contains("byte cap"),
        "{r}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn names_that_resolve_to_private_addresses_lead_nowhere() {
    // As in the cluster: only public addresses. `localhost` is allowed by name but is loopback.
    let h = start(1 << 20, false).await;
    let r = exchange(
        &h,
        &format!(
            "CONNECT localhost:{0} HTTP/1.1\r\nHost: localhost:{0}\r\n\r\n",
            h.tls_upstream
        ),
    )
    .await;
    assert!(
        r.starts_with("HTTP/1.1 403") && r.contains("non-public"),
        "{r}"
    );
    assert_eq!(h.upstream_spoken_to.load(Ordering::SeqCst), 0);
}
