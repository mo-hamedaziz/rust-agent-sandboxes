//! `agent-cli ui` (ADR-0028): a proxy on this machine's loopback that opens the agent loop's web UI
//! in the browser. It adds the person's token to every request, so the browser never holds a
//! credential; the token is renewed before it expires.
//!
//! Only this browser session gets in: the proxy prints a URL with a secret key, which it turns into
//! an HttpOnly, SameSite=Strict cookie; every other request needs that cookie. Form posts must come
//! from the proxy's own origin, so another site cannot make the browser act through it.

use std::sync::Arc;

use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

pub use crate::tokens::TokenSource;
use crate::tokens::Tokens;

struct Proxy {
    upstream: String,
    upstream_origin: String,
    origin: String,
    key: String,
    http: reqwest::Client,
    tokens: Tokens,
}

const COOKIE: &str = "agent_ui";

impl Proxy {
    fn token(&self) -> Result<String> {
        self.tokens.get()
    }
}

pub async fn serve(
    upstream: &str,
    http: reqwest::Client,
    source: TokenSource,
    port: u16,
    open_browser: bool,
) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .with_context(|| format!("listen on 127.0.0.1:{port}"))?;
    let addr = listener.local_addr()?;
    let key = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let upstream = upstream.trim_end_matches('/').to_string();
    let parsed = reqwest::Url::parse(&upstream)?;
    let proxy = Arc::new(Proxy {
        upstream_origin: parsed.origin().ascii_serialization(),
        upstream,
        origin: format!("http://{addr}"),
        key: key.clone(),
        http,
        tokens: Tokens::new(source),
    });
    // Fail now, not on the first page, if there is no token to be had.
    proxy.token()?;
    let url = format!("http://{addr}/?key={key}");
    eprintln!("agent UI on {url}\n(only this link gets in; Ctrl-C to stop)");
    if open_browser {
        let _ = std::process::Command::new("open").arg(&url).status();
    }
    let app = axum::Router::new().fallback(handle).with_state(proxy);
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// An error with its causes: reqwest's own message alone ("error sending request") hides them.
fn chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        out.push_str(": ");
        out.push_str(&c.to_string());
        cause = c.source();
    }
    out
}

fn refuse(status: StatusCode, why: &str) -> Response {
    (status, format!("{why}\n")).into_response()
}

fn has_cookie(req: &Request, key: &str) -> bool {
    req.headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .any(|(name, value)| name == COOKIE && value == key)
}

async fn handle(State(p): State<Arc<Proxy>>, req: Request) -> Response {
    let path_q = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".into());

    // The one-time link: trade the key for the cookie.
    if req.uri().path() == "/" {
        let given = req
            .uri()
            .query()
            .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("key=")));
        if given == Some(p.key.as_str()) {
            let cookie = format!("{COOKIE}={}; Path=/; HttpOnly; SameSite=Strict", p.key);
            return Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, "/ui/sessions")
                .header(header::SET_COOKIE, cookie)
                .body(Body::empty())
                .unwrap();
        }
        if has_cookie(&req, &p.key) {
            return Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, "/ui/sessions")
                .body(Body::empty())
                .unwrap();
        }
        return refuse(StatusCode::FORBIDDEN, "open the link agent-cli ui printed");
    }
    if !has_cookie(&req, &p.key) {
        return refuse(StatusCode::FORBIDDEN, "open the link agent-cli ui printed");
    }
    let method = req.method().clone();
    if method != Method::GET && method != Method::HEAD {
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if origin != Some(p.origin.as_str()) {
            return refuse(StatusCode::FORBIDDEN, "cross-origin request refused");
        }
    }

    let idempotent = method == Method::GET || method == Method::HEAD;
    let token = match p.token() {
        Ok(t) => t,
        Err(e) => return refuse(StatusCode::BAD_GATEWAY, &format!("no token: {e:#}")),
    };
    let mut upstream = p
        .http
        .request(method, format!("{}{path_q}", p.upstream))
        .bearer_auth(token);
    for name in [header::CONTENT_TYPE, header::ACCEPT] {
        if let Some(v) = req.headers().get(&name) {
            upstream = upstream.header(name, v);
        }
    }
    if let Some(v) = req.headers().get("sec-fetch-site") {
        upstream = upstream.header("sec-fetch-site", v);
    }
    if req.headers().contains_key(header::ORIGIN) {
        // Checked above; the agent loop compares it with its own host.
        upstream = upstream.header(header::ORIGIN, &p.upstream_origin);
    }
    let body = match axum::body::to_bytes(req.into_body(), 1 << 20).await {
        Ok(b) => b,
        Err(_) => return refuse(StatusCode::PAYLOAD_TOO_LARGE, "request too large"),
    };
    let upstream = upstream.body(body);
    // A pooled keep-alive connection the other side has just closed fails before anything is
    // sent: a GET is safe to send again, once, on a fresh connection.
    let mut attempt = 0;
    let resp = loop {
        let Some(req) = upstream.try_clone() else {
            break upstream.send().await;
        };
        match req.send().await {
            Err(e) if idempotent && attempt == 0 && (e.is_connect() || e.is_request()) => {
                eprintln!("agent loop connection failed, retrying once: {}", chain(&e));
                attempt += 1;
            }
            other => break other,
        }
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            return refuse(
                StatusCode::BAD_GATEWAY,
                &format!("agent loop unreachable: {}", chain(&e)),
            );
        }
    };
    let mut out = Response::builder().status(resp.status().as_u16());
    for (name, value) in resp.headers() {
        let skip = matches!(
            name.as_str(),
            "connection" | "transfer-encoding" | "content-length" | "keep-alive"
        );
        if !skip && let Ok(v) = HeaderValue::from_bytes(value.as_bytes()) {
            out = out.header(name.as_str(), v);
        }
    }
    out.body(Body::from_stream(resp.bytes_stream()))
        .unwrap_or_else(|_| refuse(StatusCode::BAD_GATEWAY, "bad upstream response"))
}
