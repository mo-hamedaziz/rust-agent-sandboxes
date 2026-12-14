//! TLS for the dispatcher's two APIs (ADR-0023).
//!
//! The certificate comes from cert-manager as a mounted secret (`tls.crt`, `tls.key`). The kubelet
//! updates the files when cert-manager renews it; [`ReloadingCert`] checks them periodically and
//! serves the new pair to new connections, with no restart.
//!
//! [`TlsListener`] plugs TLS into `axum::serve`: a background task accepts TCP connections and
//! runs each handshake in its own task (with a timeout), so a slow client cannot hold up others.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use rustls::ServerConfig;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The serving certificate, reloaded from its files when they change.
#[derive(Debug)]
pub struct ReloadingCert {
    cert_file: PathBuf,
    key_file: PathBuf,
    current: RwLock<(Vec<u8>, Arc<CertifiedKey>)>,
}

fn read_pair(cert_file: &Path, key_file: &Path) -> Result<(Vec<u8>, Arc<CertifiedKey>)> {
    let cert_pem =
        std::fs::read(cert_file).with_context(|| format!("read {}", cert_file.display()))?;
    let key_pem =
        std::fs::read(key_file).with_context(|| format!("read {}", key_file.display()))?;
    let chain = CertificateDer::pem_slice_iter(&cert_pem)
        .collect::<Result<Vec<_>, _>>()
        .context("parse certificate PEM")?;
    anyhow::ensure!(
        !chain.is_empty(),
        "no certificate in {}",
        cert_file.display()
    );
    let key = PrivateKeyDer::from_pem_slice(&key_pem).context("parse private key PEM")?;
    let signing_key = rustls::crypto::ring::sign::any_supported_type(&key)
        .map_err(|e| anyhow::anyhow!("unsupported private key: {e}"))?;
    let mut both = cert_pem;
    both.extend_from_slice(&key_pem);
    Ok((both, Arc::new(CertifiedKey::new(chain, signing_key))))
}

impl ReloadingCert {
    pub fn load(cert_file: impl Into<PathBuf>, key_file: impl Into<PathBuf>) -> Result<Arc<Self>> {
        let (cert_file, key_file) = (cert_file.into(), key_file.into());
        let current = read_pair(&cert_file, &key_file)?;
        Ok(Arc::new(Self {
            cert_file,
            key_file,
            current: RwLock::new(current),
        }))
    }

    /// Re-read the files; returns true if the pair changed. A half-written pair (the kubelet swaps
    /// both files at once, but be safe) fails to parse and keeps the current one.
    pub fn reload(&self) -> Result<bool> {
        let (bytes, key) = read_pair(&self.cert_file, &self.key_file)?;
        let mut current = self.current.write().unwrap();
        if current.0 == bytes {
            return Ok(false);
        }
        *current = (bytes, key);
        Ok(true)
    }

    /// Check the files every `interval`, for as long as the process runs.
    pub fn spawn_reloader(self: &Arc<Self>, interval: Duration) {
        let this = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(interval);
            tick.tick().await;
            loop {
                tick.tick().await;
                match this.reload() {
                    Ok(true) => tracing::info!(
                        cert = %this.cert_file.display(),
                        "TLS certificate changed on disk; serving the new one"
                    ),
                    Ok(false) => {}
                    Err(e) => tracing::warn!(
                        "TLS certificate reload failed, keeping the current one: {e:#}"
                    ),
                }
            }
        });
    }
}

impl ResolvesServerCert for ReloadingCert {
    fn resolve(&self, _hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.current.read().unwrap().1.clone())
    }
}

/// A server config (TLS 1.2 and 1.3, ring) that serves whatever `cert` holds.
pub fn server_config(cert: Arc<ReloadingCert>) -> Result<Arc<ServerConfig>> {
    let mut config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .context("TLS protocol versions")?
            .with_no_client_auth()
            .with_cert_resolver(cert);
    // HTTP/1.1 only: that is what the APIs serve (axum without its http2 feature). Offering h2 made
    // clients that prefer it (curl) send an HTTP/2 preface the server then drops.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

/// A listener for `axum::serve` that yields connections after a successful TLS handshake.
pub struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local: SocketAddr,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, config: Arc<ServerConfig>) -> io::Result<Self> {
        let local = tcp.local_addr()?;
        let acceptor = TlsAcceptor::from(config);
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            loop {
                let (stream, peer) = match tcp.accept().await {
                    Ok(conn) => conn,
                    Err(e) => {
                        tracing::warn!("accept failed: {e}");
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                        Ok(Ok(tls)) => {
                            let _ = tx.send((tls, peer)).await;
                        }
                        // Plain HTTP, a client that does not trust the CA, a scanner: not ours to log loudly.
                        Ok(Err(e)) => tracing::debug!(%peer, "TLS handshake failed: {e}"),
                        Err(_) => tracing::debug!(%peer, "TLS handshake timed out"),
                    }
                });
            }
        });
        Ok(Self { rx, local })
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(conn) => conn,
            // The accept task never ends while the listener lives.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local)
    }
}

/// A reqwest client that trusts only the certificates in `ca_file` (the in-cluster CA bundle),
/// never the system's roots. Without a file it trusts nothing, so it can speak plain HTTP only.
/// (The images are `scratch`: with the system's roots, reqwest's platform verifier fails to
/// build a client at all.)
pub fn http_client(ca_file: Option<&Path>) -> Result<reqwest::Client> {
    sandbox_protocol::install_crypto_provider();
    let certs = match ca_file {
        Some(ca_file) => {
            let pem =
                std::fs::read(ca_file).with_context(|| format!("read {}", ca_file.display()))?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem).context("parse CA bundle")?;
            anyhow::ensure!(!certs.is_empty(), "no certificate in {}", ca_file.display());
            certs
        }
        None => Vec::new(),
    };
    reqwest::Client::builder()
        .tls_certs_only(certs)
        .build()
        .context("build HTTP client")
}

/// Re-exported for crates that build HTTP clients but do not depend on `sandbox-protocol`.
pub use sandbox_protocol::install_crypto_provider;
