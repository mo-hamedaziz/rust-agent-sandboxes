//! The relay's egress forwarder (ADR-0034): an HTTP proxy on the pod's loopback for the executor's
//! commands (`HTTP(S)_PROXY=http://127.0.0.1:3128`). It adds the pod's egress token to each request
//! and passes the connection, over TLS from the in-cluster CA, to the egress proxy, which decides.
//!
//! The forwarder decides nothing itself: it reads the request head, replaces any
//! `Proxy-Authorization` with the pod's own token, and then copies bytes both ways. The token has
//! the audience `agent-egress`, so the egress proxy cannot replay it to the dispatcher, and it
//! lives in the relay container, which the executor's commands cannot read.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;

/// Largest request head accepted from a command.
const MAX_HEAD: usize = 16 * 1024;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Config {
    /// Where commands find the proxy: `127.0.0.1:3128`, the pod's loopback.
    pub listen: String,
    /// The egress proxy, e.g. `https://egress-proxy.agent-egress.svc.cluster.local:3128`.
    pub proxy_url: String,
    /// The pod's projected token for the audience `agent-egress`, re-read for every connection.
    pub token_file: PathBuf,
    /// PEM bundle to trust for the egress proxy (the in-cluster CA), trusted alone.
    pub ca_file: PathBuf,
}

struct Forwarder {
    host: String,
    port: u16,
    server_name: ServerName<'static>,
    tls: TlsConnector,
    token_file: PathBuf,
}

/// Bind the forwarder's address and serve it until the process ends.
pub async fn serve(cfg: Config) -> Result<()> {
    let listener = TcpListener::bind(&cfg.listen)
        .await
        .with_context(|| format!("bind {}", cfg.listen))?;
    serve_on(listener, cfg).await
}

pub async fn serve_on(listener: TcpListener, cfg: Config) -> Result<()> {
    let fwd = Arc::new(Forwarder::new(&cfg)?);
    tracing::info!(listen = %listener.local_addr()?, proxy = cfg.proxy_url, "egress forwarder listening");
    loop {
        let (client, _) = listener.accept().await.context("accept")?;
        let fwd = fwd.clone();
        tokio::spawn(async move {
            if let Err(e) = fwd.forward(client).await {
                tracing::debug!("egress connection: {e:#}");
            }
        });
    }
}

impl Forwarder {
    fn new(cfg: &Config) -> Result<Self> {
        let rest = cfg
            .proxy_url
            .strip_prefix("https://")
            .context("the egress proxy URL must be https://")?
            .trim_end_matches('/');
        let (host, port) = match rest.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().context("egress proxy port")?),
            None => (rest.to_string(), 443),
        };
        let pem = std::fs::read(&cfg.ca_file)
            .with_context(|| format!("read {}", cfg.ca_file.display()))?;
        let mut roots = rustls::RootCertStore::empty();
        for cert in CertificateDer::pem_slice_iter(&pem) {
            roots.add(cert.context("parse CA PEM")?)?;
        }
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
        Ok(Self {
            server_name: ServerName::try_from(host.clone()).context("egress proxy host")?,
            host,
            port,
            tls: TlsConnector::from(Arc::new(config)),
            token_file: cfg.token_file.clone(),
        })
    }

    async fn forward(&self, mut client: TcpStream) -> Result<()> {
        let (head, rest) = match tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut client)).await {
            Ok(Ok(read)) => read,
            Ok(Err(e)) => {
                reply(&mut client, 400, &format!("{e:#}")).await;
                return Err(e);
            }
            Err(_) => bail!("no request head within {HEAD_TIMEOUT:?}"),
        };
        let token = match std::fs::read_to_string(&self.token_file) {
            Ok(t) => t.trim().to_string(),
            Err(e) => {
                reply(&mut client, 502, "no egress token in the sandbox").await;
                bail!("read {}: {e}", self.token_file.display());
            }
        };
        let upstream = async {
            let tcp = TcpStream::connect((self.host.as_str(), self.port)).await?;
            tcp.set_nodelay(true)?;
            anyhow::Ok(self.tls.connect(self.server_name.clone(), tcp).await?)
        };
        let mut upstream = match tokio::time::timeout(CONNECT_TIMEOUT, upstream).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                reply(&mut client, 502, "egress proxy unavailable").await;
                return Err(e.context("connect to the egress proxy"));
            }
            Err(_) => {
                reply(&mut client, 504, "egress proxy timed out").await;
                bail!("connect to the egress proxy timed out");
            }
        };
        upstream.write_all(&with_token(&head, &token)).await?;
        upstream.write_all(&rest).await?;
        tokio::io::copy_bidirectional(&mut client, &mut upstream).await?;
        Ok(())
    }
}

/// Read up to the end of the request head. Returns the head (without its final empty line) and
/// any bytes read past it.
pub async fn read_head<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(end) = find(&buf, b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            buf.truncate(end + 2);
            return Ok((buf, rest));
        }
        if buf.len() > MAX_HEAD {
            bail!("request head larger than {MAX_HEAD} bytes");
        }
        let n = r.read(&mut chunk).await?;
        if n == 0 {
            bail!("connection closed before the end of the request head");
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// The head with every `Proxy-Authorization` line replaced by the pod's token, and the final
/// empty line restored. `head` ends with the CRLF of its last line.
pub fn with_token(head: &[u8], token: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(head.len() + token.len() + 40);
    for line in head.split_inclusive(|&b| b == b'\n') {
        let is_auth = line.len() > 20 && line[..20].eq_ignore_ascii_case(b"proxy-authorization:");
        if !is_auth {
            out.extend_from_slice(line);
        }
    }
    out.extend_from_slice(format!("Proxy-Authorization: Bearer {token}\r\n\r\n").as_bytes());
    out
}

async fn reply(client: &mut TcpStream, status: u16, message: &str) {
    let reason = match status {
        400 => "Bad Request",
        502 => "Bad Gateway",
        _ => "Gateway Timeout",
    };
    let body = format!("sandbox egress: {message}\n");
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = client.write_all(resp.as_bytes()).await;
    let _ = client.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_head_ends_at_the_empty_line_and_keeps_what_follows() {
        let mut input: &[u8] = b"POST http://a/ HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n\r\nhi";
        let (head, rest) = read_head(&mut input).await.unwrap();
        assert_eq!(
            head,
            b"POST http://a/ HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\n"
        );
        assert_eq!(rest, b"hi");
    }

    #[test]
    fn a_commands_own_proxy_credentials_are_replaced_by_the_pods_token() {
        let head = b"CONNECT a:443 HTTP/1.1\r\nHost: a:443\r\nPROXY-AUTHORIZATION: Bearer forged\r\nproxy-authorization: Basic eDp5\r\n";
        let out = String::from_utf8(with_token(head, "pod-token")).unwrap();
        assert_eq!(
            out,
            "CONNECT a:443 HTTP/1.1\r\nHost: a:443\r\nProxy-Authorization: Bearer pod-token\r\n\r\n"
        );
    }
}
