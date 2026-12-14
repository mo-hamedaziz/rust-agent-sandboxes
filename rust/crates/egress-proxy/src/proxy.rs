//! One connection through the egress proxy (ADR-0034), in order:
//! 1. **Who:** the `Proxy-Authorization` bearer token must be a sandbox pod's token for the
//!    audience `agent-egress` (TokenReview), and the dispatcher must name the session that pod
//!    belongs to. A warm sandbox without a session gets nothing.
//! 2. **Where:** a host name (not an address) on the allow-list of the session's egress profile
//!    (ADR-0035), as the dispatcher returns it for this connection; CONNECT to port 443 only,
//!    plain HTTP to port 80 only; the name must resolve to public addresses only.
//! 3. **How much:** the session's bytes in both directions stay under its profile's cap.
//! 4. **What:** a CONNECT tunnel must start with a TLS ClientHello whose server name is the host
//!    asked for. A plain HTTP request is forwarded alone, with `Connection: close`.
//!
//! Every connection ends with one audit line: pod, session, owner, profile, method, host, port,
//! bytes each way, verdict and reason.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use dispatcher::auth::{Authenticator, Caller};
use dispatcher::client::ControlClient;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::allow::{AllowList, normalize_host};
use crate::{addr, hello};

const MAX_HEAD: usize = 16 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a successful TokenReview is reused for the same token.
const REVIEW_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone)]
pub struct Config {
    /// The service account sandbox pods run as.
    pub sandbox_user: String,
    /// The only port CONNECT may reach (443) and the only port plain HTTP may reach (80).
    pub tls_port: u16,
    pub http_port: u16,
    /// Connect to non-public addresses too. Tests only: in the cluster, never.
    pub allow_private: bool,
    /// Close a connection after this long without a byte in either direction.
    pub idle_timeout: Duration,
}

/// The session a sandbox pod belongs to, and what its egress profile allows.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRef {
    pub session: String,
    pub owner: String,
    /// The profile's name, for the audit line.
    pub egress: String,
    pub allow: AllowList,
    /// Bytes the session may move through the proxy, both directions together.
    pub byte_cap: u64,
}

pub enum Lookup {
    /// Ask the dispatcher, as the egress proxy's own identity.
    Dispatcher(ControlClient),
    /// Pod name -> session, for tests; change it to end or start sessions.
    Static(Arc<Mutex<HashMap<String, SessionRef>>>),
}

impl Lookup {
    async fn session(&self, pod: &str, uid: &str) -> Result<Option<SessionRef>> {
        match self {
            Lookup::Dispatcher(client) => {
                let Some(s) = client.egress_session(pod, uid).await? else {
                    return Ok(None);
                };
                let allow = AllowList::parse(&s.hosts.join(","))
                    .with_context(|| format!("egress profile {}", s.egress))?;
                Ok(Some(SessionRef {
                    session: s.session,
                    owner: s.owner,
                    egress: s.egress,
                    allow,
                    byte_cap: s.byte_cap,
                }))
            }
            Lookup::Static(table) => Ok(table.lock().unwrap().get(pod).cloned()),
        }
    }
}

pub struct Proxy {
    cfg: Config,
    auth: Authenticator,
    lookup: Lookup,
    /// Bytes used per session since the proxy started.
    usage: Mutex<HashMap<String, Arc<AtomicU64>>>,
    reviewed: Mutex<HashMap<String, (Caller, Instant)>>,
}

/// What became of a connection, for the audit line.
#[derive(Debug, PartialEq)]
enum Outcome {
    /// Carried to the end.
    Allowed,
    /// Refused before anything reached the host.
    Denied(String),
    /// Stopped while carrying: byte cap or idle.
    Cut(String),
    /// The host could not be reached, or the connection failed.
    Error(String),
}

#[derive(Default)]
struct Audit {
    pod: Option<String>,
    session: Option<String>,
    owner: Option<String>,
    egress: Option<String>,
    method: Option<String>,
    host: Option<String>,
    port: Option<u16>,
    up: Arc<AtomicU64>,
    down: Arc<AtomicU64>,
}

impl Audit {
    fn emit(&self, outcome: &Outcome, started: Instant) {
        let (verdict, reason) = match outcome {
            Outcome::Allowed => ("allowed", ""),
            Outcome::Denied(r) => ("denied", r.as_str()),
            Outcome::Cut(r) => ("cut", r.as_str()),
            Outcome::Error(r) => ("error", r.as_str()),
        };
        let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "-".into());
        tracing::info!(
            target: "audit",
            pod = %dash(&self.pod),
            session = %dash(&self.session),
            owner = %dash(&self.owner),
            egress = %dash(&self.egress),
            method = %dash(&self.method),
            host = %dash(&self.host),
            port = self.port.unwrap_or(0),
            bytes_up = self.up.load(Ordering::Relaxed),
            bytes_down = self.down.load(Ordering::Relaxed),
            ms = started.elapsed().as_millis() as u64,
            verdict,
            reason,
            "egress"
        );
    }
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn parse(head: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(head).map_err(|_| "request head is not text")?;
        let mut lines = text.split("\r\n").filter(|l| !l.is_empty());
        let first = lines.next().ok_or("empty request")?;
        let mut parts = first.split(' ');
        let (Some(method), Some(target), Some(version), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(format!("malformed request line {first:?}"));
        };
        if !version.starts_with("HTTP/1.") {
            return Err(format!("unsupported HTTP version {version:?}"));
        }
        let mut headers = Vec::new();
        for line in lines {
            if line.starts_with([' ', '\t']) {
                return Err("folded header lines are not accepted".into());
            }
            let (name, value) = line.split_once(':').ok_or("malformed header line")?;
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
        Ok(Self {
            method: method.to_string(),
            target: target.to_string(),
            headers,
        })
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn bearer(&self) -> Option<&str> {
        let value = self.header("proxy-authorization")?;
        let (scheme, token) = value.split_once(' ')?;
        scheme
            .eq_ignore_ascii_case("bearer")
            .then(|| token.trim())
            .filter(|t| !t.is_empty())
    }
}

/// Where a request goes.
struct Target {
    host: String,
    port: u16,
    /// CONNECT (a TLS tunnel) rather than plain HTTP.
    tunnel: bool,
    /// Plain HTTP: the path and query to ask the host for.
    path: String,
}

/// `Err((status, reason))` when the target is not acceptable.
fn target(req: &Request) -> Result<Target, (u16, String)> {
    let bad = |r: &str| (400, r.to_string());
    let (authority, tunnel, path) = if req.method == "CONNECT" {
        (req.target.as_str(), true, String::new())
    } else {
        let lower = req.target.to_ascii_lowercase();
        if lower.starts_with("https://") {
            return Err(bad("https goes through CONNECT"));
        }
        if !lower.starts_with("http://") {
            return Err(bad(
                "this is a proxy: the request needs an absolute http:// URL",
            ));
        }
        let rest = &req.target["http://".len()..];
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let path = match &rest[end..] {
            "" => "/".to_string(),
            p if p.starts_with('/') => p.to_string(),
            p => format!("/{p}"),
        };
        (
            &rest[..end],
            false,
            path.split('#').next().unwrap_or("/").to_string(),
        )
    };
    if authority.contains('@') {
        return Err(bad("credentials in the URL are not accepted"));
    }
    if authority.starts_with('[') {
        return Err((403, "IP addresses are not allowed: use a host name".into()));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| bad("invalid port"))?),
        None if tunnel => return Err(bad("CONNECT needs host:port")),
        None => (authority, 80),
    };
    if host.parse::<std::net::IpAddr>().is_ok() {
        return Err((403, "IP addresses are not allowed: use a host name".into()));
    }
    let host = normalize_host(host).ok_or_else(|| bad("invalid host name"))?;
    Ok(Target {
        host,
        port,
        tunnel,
        path,
    })
}

impl Proxy {
    pub fn new(cfg: Config, auth: Authenticator, lookup: Lookup) -> Self {
        Self {
            cfg,
            auth,
            lookup,
            usage: Mutex::default(),
            reviewed: Mutex::default(),
        }
    }

    /// Bytes session `id` has used.
    pub fn used(&self, id: &str) -> u64 {
        self.usage
            .lock()
            .unwrap()
            .get(id)
            .map_or(0, |u| u.load(Ordering::Relaxed))
    }

    /// Serve one client connection (already decrypted) to the end, then write its audit line.
    pub async fn handle<S>(self: Arc<Self>, mut client: S)
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let started = Instant::now();
        let mut audit = Audit::default();
        let outcome = self.serve(&mut client, &mut audit).await;
        let _ = client.shutdown().await;
        audit.emit(&outcome, started);
    }

    async fn serve<S>(&self, client: &mut S, a: &mut Audit) -> Outcome
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        let (head, rest) = match tokio::time::timeout(HEAD_TIMEOUT, read_head(client)).await {
            Ok(Ok(read)) => read,
            Ok(Err(e)) => return deny(client, 400, &e).await,
            Err(_) => return Outcome::Denied("no request head in time".into()),
        };
        let req = match Request::parse(&head) {
            Ok(req) => req,
            Err(e) => return deny(client, 400, &e).await,
        };
        a.method = Some(req.method.clone());

        // 1. Who: a sandbox pod, bound to a session.
        let Some(token) = req.bearer() else {
            return deny(client, 407, "no egress token").await;
        };
        let caller = match self.review(token).await {
            Ok(Some(caller)) => caller,
            Ok(None) => return deny(client, 407, "invalid egress token").await,
            Err(e) => {
                tracing::error!("token review failed: {e:#}");
                return deny(client, 503, "token review failed").await;
            }
        };
        a.pod = caller.pod_name.clone();
        let (Some(pod), Some(uid)) = (&caller.pod_name, &caller.pod_uid) else {
            return deny(client, 403, "not a sandbox pod").await;
        };
        if caller.username != self.cfg.sandbox_user {
            return deny(client, 403, "not a sandbox pod").await;
        }
        let session = match self.lookup.session(pod, uid).await {
            Ok(Some(session)) => session,
            Ok(None) => return deny(client, 403, "the sandbox has no session").await,
            Err(e) => {
                tracing::error!("session lookup failed: {e:#}");
                return deny(client, 503, "session lookup failed").await;
            }
        };
        a.session = Some(session.session.clone());
        a.owner = Some(session.owner.clone());
        a.egress = Some(session.egress.clone());

        // 2. Where.
        let t = match target(&req) {
            Ok(t) => t,
            Err((status, reason)) => return deny(client, status, &reason).await,
        };
        a.host = Some(t.host.clone());
        a.port = Some(t.port);
        let port = if t.tunnel {
            self.cfg.tls_port
        } else {
            self.cfg.http_port
        };
        if t.port != port {
            let what = if t.tunnel { "CONNECT" } else { "plain HTTP" };
            return deny(
                client,
                403,
                &format!("port {} not allowed: {what} to port {port} only", t.port),
            )
            .await;
        }
        if !session.allow.allows(&t.host) {
            let reason = format!(
                "host not on the allow-list of egress profile {}",
                session.egress
            );
            return deny(client, 403, &reason).await;
        }

        // 3. How much.
        let used = self.usage_of(&session.session);
        if used.load(Ordering::Relaxed) >= session.byte_cap {
            return deny(client, 403, "session byte cap reached").await;
        }

        let upstream = match self.connect(&t.host, t.port).await {
            Ok(s) => s,
            Err(Unreachable::Private) => {
                return deny(client, 403, "host resolves to a non-public address").await;
            }
            Err(Unreachable::Other(e)) => {
                let _ = respond(client, 502, &format!("cannot reach {}: {e}", t.host)).await;
                return Outcome::Error(e);
            }
        };

        // 4. What.
        let budget = Budget {
            used,
            cap: session.byte_cap,
            last: Mutex::new(Instant::now()),
        };
        if t.tunnel {
            self.tunnel(client, rest, upstream, &t.host, &budget, a)
                .await
        } else {
            self.forward_http(client, &req, rest, upstream, &t, &budget, a)
                .await
        }
    }

    async fn tunnel<S>(
        &self,
        client: &mut S,
        mut hello_bytes: Vec<u8>,
        upstream: TcpStream,
        host: &str,
        budget: &Budget,
        a: &Audit,
    ) -> Outcome
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        if client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
            .is_err()
        {
            return Outcome::Error("client went away".into());
        }
        // The tunnel must start with a ClientHello for the host asked for. After the 200 there is
        // no way to answer in HTTP, so a refusal just closes the tunnel.
        let mut chunk = [0u8; 4096];
        loop {
            match hello::parse(&hello_bytes) {
                hello::Parsed::NeedMore => {}
                hello::Parsed::Hello(Some(name))
                    if normalize_host(&name).as_deref() == Some(host) =>
                {
                    break;
                }
                hello::Parsed::Hello(Some(name)) => {
                    return Outcome::Denied(format!("TLS server name {name} is not {host}"));
                }
                hello::Parsed::Hello(None) => {
                    return Outcome::Denied("TLS without a server name".into());
                }
                hello::Parsed::Invalid(why) => {
                    return Outcome::Denied(format!("tunnel does not start with TLS: {why}"));
                }
            }
            match tokio::time::timeout(HEAD_TIMEOUT, client.read(&mut chunk)).await {
                Ok(Ok(0)) => return Outcome::Denied("closed before a TLS ClientHello".into()),
                Ok(Ok(n)) => hello_bytes.extend_from_slice(&chunk[..n]),
                Ok(Err(e)) => return Outcome::Error(e.to_string()),
                Err(_) => return Outcome::Denied("no TLS ClientHello in time".into()),
            }
        }
        let (ur, mut uw) = upstream.into_split();
        if let Err(stop) = budget.spend(hello_bytes.len(), &a.up) {
            return stop.outcome();
        }
        if let Err(e) = uw.write_all(&hello_bytes).await {
            return Outcome::Error(e.to_string());
        }
        let (cr, mut cw) = tokio::io::split(client);
        let up = pipe(cr, &mut uw, budget, &a.up, None, true);
        let down = pipe(ur, &mut cw, budget, &a.down, None, true);
        self.carry(up, down, budget).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward_http<S>(
        &self,
        client: &mut S,
        req: &Request,
        rest: Vec<u8>,
        upstream: TcpStream,
        t: &Target,
        budget: &Budget,
        a: &Audit,
    ) -> Outcome
    where
        S: AsyncRead + AsyncWrite + Unpin + Send,
    {
        if req.header("transfer-encoding").is_some() {
            let _ = respond(client, 411, "chunked request bodies are not supported").await;
            return Outcome::Denied("chunked request body".into());
        }
        let body_len = match req.header("content-length").map(str::parse::<u64>) {
            None => 0,
            Some(Ok(n)) => n,
            Some(Err(_)) => return deny(client, 400, "invalid Content-Length").await,
        };
        // Hop-by-hop and proxy headers stay here; the host gets one request and closes.
        let mut head = format!("{} {} HTTP/1.1\r\n", req.method, t.path);
        head.push_str(&format!("Host: {}\r\n", t.host));
        for (name, value) in &req.headers {
            let drop = matches!(
                name.as_str(),
                "host"
                    | "connection"
                    | "keep-alive"
                    | "te"
                    | "trailer"
                    | "upgrade"
                    | "transfer-encoding"
            ) || name.starts_with("proxy-");
            if !drop {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
        }
        head.push_str("Connection: close\r\n\r\n");

        let (ur, mut uw) = upstream.into_split();
        let first = &rest[..rest.len().min(body_len as usize)];
        if let Err(stop) = budget.spend(head.len() + first.len(), &a.up) {
            return stop.outcome();
        }
        if uw.write_all(head.as_bytes()).await.is_err() || uw.write_all(first).await.is_err() {
            return Outcome::Error("host closed the connection".into());
        }
        let remaining = body_len - first.len() as u64;
        // The request's write half stays open until the response is in: a half-close (FIN)
        // after the request makes many servers and CDNs drop the connection without answering.
        let (cr, mut cw) = tokio::io::split(client);
        let up = pipe(cr, &mut uw, budget, &a.up, Some(remaining), false);
        let down = pipe(ur, &mut cw, budget, &a.down, None, true);
        self.carry(up, down, budget).await
    }

    /// Run both directions until both are done, the cap is reached, or the connection idles.
    async fn carry(
        &self,
        up: impl Future<Output = Result<(), Stop>>,
        down: impl Future<Output = Result<(), Stop>>,
        budget: &Budget,
    ) -> Outcome {
        let both = async { tokio::try_join!(up, down).map(|_| ()) };
        let result = tokio::select! {
            r = both => r,
            _ = idle(budget, self.cfg.idle_timeout) => Err(Stop::Idle),
        };
        match result {
            Ok(()) => Outcome::Allowed,
            Err(stop) => stop.outcome(),
        }
    }

    fn usage_of(&self, session: &str) -> Arc<AtomicU64> {
        self.usage
            .lock()
            .unwrap()
            .entry(session.to_string())
            .or_default()
            .clone()
    }

    async fn review(&self, token: &str) -> Result<Option<Caller>> {
        if let Some((caller, at)) = self.reviewed.lock().unwrap().get(token)
            && at.elapsed() < REVIEW_TTL
        {
            return Ok(Some(caller.clone()));
        }
        let reviewed = self.auth.review(token).await?;
        if let Some(caller) = &reviewed {
            let mut cache = self.reviewed.lock().unwrap();
            if cache.len() > 1024 {
                cache.retain(|_, (_, at)| at.elapsed() < REVIEW_TTL);
            }
            cache.insert(token.to_string(), (caller.clone(), Instant::now()));
        }
        Ok(reviewed)
    }

    async fn connect(&self, host: &str, port: u16) -> Result<TcpStream, Unreachable> {
        let resolved = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .map_err(|_| Unreachable::Other("name lookup timed out".into()))?
            .map_err(|e| Unreachable::Other(format!("name lookup failed: {e}")))?;
        let addrs: Vec<SocketAddr> = resolved.collect();
        let usable: Vec<SocketAddr> = addrs
            .iter()
            .copied()
            .filter(|a| self.cfg.allow_private || addr::is_public(a.ip()))
            .collect();
        if usable.is_empty() {
            return Err(if addrs.is_empty() {
                Unreachable::Other("no address".into())
            } else {
                Unreachable::Private
            });
        }
        let mut last = String::from("connection failed");
        for addr in usable {
            match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
                Ok(Ok(stream)) => {
                    let _ = stream.set_nodelay(true);
                    return Ok(stream);
                }
                Ok(Err(e)) => last = e.to_string(),
                Err(_) => last = "connection timed out".into(),
            }
        }
        Err(Unreachable::Other(last))
    }
}

enum Unreachable {
    Private,
    Other(String),
}

struct Budget {
    used: Arc<AtomicU64>,
    cap: u64,
    last: Mutex<Instant>,
}

impl Budget {
    /// Count `n` bytes against the session's cap; refuse them if they would exceed it.
    fn spend(&self, n: usize, direction: &AtomicU64) -> Result<(), Stop> {
        let n = n as u64;
        let before = self.used.fetch_add(n, Ordering::Relaxed);
        if before + n > self.cap {
            // The bytes are not sent, but the session is spent: later connections are refused.
            self.used.fetch_sub(n, Ordering::Relaxed);
            self.used.fetch_max(self.cap, Ordering::Relaxed);
            return Err(Stop::Cap);
        }
        direction.fetch_add(n, Ordering::Relaxed);
        *self.last.lock().unwrap() = Instant::now();
        Ok(())
    }
}

#[derive(Debug)]
enum Stop {
    Cap,
    Idle,
    Io(String),
}

impl Stop {
    fn outcome(self) -> Outcome {
        match self {
            Stop::Cap => Outcome::Cut("session byte cap reached".into()),
            Stop::Idle => Outcome::Cut("idle".into()),
            Stop::Io(e) => Outcome::Error(e),
        }
    }
}

/// Copy `r` to `w` (at most `limit` bytes), counting every chunk against the budget before it is
/// written. At the end, shut down `w` if `close` (a half-close the other side sees as EOF).
/// `w` is borrowed: dropping a TCP write half would half-close it whatever `close` says.
async fn pipe<R, W>(
    mut r: R,
    w: &mut W,
    budget: &Budget,
    direction: &AtomicU64,
    limit: Option<u64>,
    close: bool,
) -> Result<(), Stop>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let io = |e: std::io::Error| Stop::Io(e.to_string());
    let mut buf = vec![0u8; 16 * 1024];
    let mut left = limit.unwrap_or(u64::MAX);
    while left > 0 {
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        let n = r.read(&mut buf[..want]).await.map_err(io)?;
        if n == 0 {
            break;
        }
        budget.spend(n, direction)?;
        w.write_all(&buf[..n]).await.map_err(io)?;
        left -= n as u64;
    }
    if close {
        let _ = w.shutdown().await;
    }
    Ok(())
}

async fn idle(budget: &Budget, timeout: Duration) {
    let tick = (timeout / 4).clamp(Duration::from_millis(50), Duration::from_secs(5));
    loop {
        tokio::time::sleep(tick).await;
        if budget.last.lock().unwrap().elapsed() >= timeout {
            return;
        }
    }
}

async fn read_head<S: AsyncRead + Unpin>(r: &mut S) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            return Err(format!("request head larger than {MAX_HEAD} bytes"));
        }
        let n = r.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed before the end of the request head".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn deny<S: AsyncWrite + Unpin>(client: &mut S, status: u16, reason: &str) -> Outcome {
    let _ = respond(client, status, reason).await;
    Outcome::Denied(reason.to_string())
}

async fn respond<S: AsyncWrite + Unpin>(
    client: &mut S,
    status: u16,
    reason: &str,
) -> std::io::Result<()> {
    let text = match status {
        400 => "Bad Request",
        403 => "Forbidden",
        407 => "Proxy Authentication Required",
        411 => "Length Required",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let body = format!("egress proxy: {reason}\n");
    let mut resp = format!(
        "HTTP/1.1 {status} {text}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if status == 407 {
        resp.push_str("Proxy-Authenticate: Bearer realm=\"agent-egress\"\r\n");
    }
    resp.push_str("\r\n");
    resp.push_str(&body);
    client.write_all(resp.as_bytes()).await?;
    client.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(head: &str) -> Request {
        Request::parse(head.as_bytes()).unwrap()
    }

    #[test]
    fn targets_by_name_and_port() {
        let t = target(&req(
            "CONNECT PyPI.org:443 HTTP/1.1\r\nHost: pypi.org:443\r\n\r\n",
        ))
        .unwrap();
        assert_eq!((t.host.as_str(), t.port, t.tunnel), ("pypi.org", 443, true));
        let t = target(&req("GET http://example.com/a?b=1#frag HTTP/1.1\r\n\r\n")).unwrap();
        assert_eq!(
            (t.host.as_str(), t.port, t.tunnel, t.path.as_str()),
            ("example.com", 80, false, "/a?b=1")
        );
        let t = target(&req("GET http://example.com:8080 HTTP/1.1\r\n\r\n")).unwrap();
        assert_eq!((t.port, t.path.as_str()), (8080, "/"));
    }

    #[test]
    fn addresses_credentials_and_origin_requests_are_refused() {
        let status = |head: &str| target(&req(head)).err().map(|(s, _)| s);
        assert_eq!(status("CONNECT 1.1.1.1:443 HTTP/1.1\r\n\r\n"), Some(403));
        assert_eq!(
            status("CONNECT [2606:4700::1111]:443 HTTP/1.1\r\n\r\n"),
            Some(403)
        );
        assert_eq!(status("GET http://10.96.0.1/ HTTP/1.1\r\n\r\n"), Some(403));
        assert_eq!(
            status("GET http://user:pw@example.com/ HTTP/1.1\r\n\r\n"),
            Some(400)
        );
        assert_eq!(
            status("GET / HTTP/1.1\r\nHost: example.com\r\n\r\n"),
            Some(400)
        );
        assert_eq!(
            status("GET https://example.com/ HTTP/1.1\r\n\r\n"),
            Some(400)
        );
        assert_eq!(status("CONNECT example.com HTTP/1.1\r\n\r\n"), Some(400));
        assert_eq!(
            status("CONNECT exa_mple.com:443 HTTP/1.1\r\n\r\n"),
            Some(400)
        );
    }

    #[test]
    fn the_bearer_token_comes_from_proxy_authorization_only() {
        assert_eq!(
            req("CONNECT a:443 HTTP/1.1\r\nProxy-Authorization: Bearer t0k\r\n\r\n").bearer(),
            Some("t0k")
        );
        assert_eq!(
            req("CONNECT a:443 HTTP/1.1\r\nProxy-Authorization: Basic eDp5\r\n\r\n").bearer(),
            None
        );
        assert_eq!(
            req("CONNECT a:443 HTTP/1.1\r\nAuthorization: Bearer t0k\r\n\r\n").bearer(),
            None
        );
        assert!(Request::parse(b"GET http://a/ HTTP/2\r\n\r\n").is_err());
        assert!(Request::parse(b"GET http://a/ HTTP/1.1\r\nX: a\r\n b\r\n\r\n").is_err());
    }
}
