//! The egress proxy (ADR-0034): the sandboxes' only way out. Sandbox relays reach it over TLS
//! with their pod's token; it lets a session's commands reach allow-listed hosts only, within a
//! byte cap, and writes an audit line for every connection.

pub mod addr;
pub mod allow;
pub mod hello;
pub mod proxy;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

pub use proxy::{Config, Lookup, Proxy, SessionRef};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Serve TLS connections (the cluster).
pub async fn serve_tls(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    proxy: Arc<Proxy>,
) -> Result<()> {
    let acceptor = TlsAcceptor::from(tls);
    loop {
        let (tcp, peer) = listener.accept().await.context("accept")?;
        let (acceptor, proxy) = (acceptor.clone(), proxy.clone());
        tokio::spawn(async move {
            let _ = tcp.set_nodelay(true);
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                Ok(Ok(tls)) => proxy.handle(tls).await,
                Ok(Err(e)) => tracing::debug!(%peer, "TLS handshake failed: {e}"),
                Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
            }
        });
    }
}

/// Serve plain TCP connections (tests).
pub async fn serve_plain(listener: TcpListener, proxy: Arc<Proxy>) -> Result<()> {
    loop {
        let (tcp, _) = listener.accept().await.context("accept")?;
        tokio::spawn(proxy.clone().handle(tcp));
    }
}
