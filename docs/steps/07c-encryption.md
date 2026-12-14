# Step 7c: encryption between the sandboxes, the agent loop and the dispatcher

- Date: 2026-11-27
- Status: Done
- Decision: [ADR-0023](../decisions/0023-tls-to-the-dispatcher.md), superseding [ADR-0019](../decisions/0019-no-in-cluster-encryption-yet.md)

## Goal

Encrypt the hops that carry bearer tokens: relay → dispatcher (8080) and agent loop → dispatcher (8081). Clients must authenticate the dispatcher. It must work on one node, where Cilium's WireGuard would encrypt nothing.

## Changes

**Platform** (`kubernetes/platform/cert-manager.yaml`): namespace `cert-manager`, HelmRepository `jetstack`, HelmReleases `cert-manager` v1.21.3 and `trust-manager` v0.26.0 (after cert-manager; no default CA package).

**Apps:**
- `kubernetes/apps/pki.yaml`: ClusterIssuer `selfsigned`; CA Certificate `in-cluster-ca`; ClusterIssuer `in-cluster-ca`; Bundle `in-cluster-ca`; Certificate `dispatcher-tls`.
- Namespaces `agent-control` and `agent-sandboxes` are labelled to receive the bundle.
- Dispatcher: mounts the `dispatcher-tls` secret; `TLS_CERT_FILE`, `TLS_KEY_FILE`.
- Sandbox template: the relay uses `https://…:8080` and `DISPATCHER_CA_FILE`, with the bundle mounted in the relay container only. The executor, which runs model-written commands, gets neither the bundle nor the token.
- Agent loop and the probe Job: `https://…:8081` and `DISPATCHER_CA_FILE`.

**Rust:**
- `dispatcher::tls`:
  - `ReloadingCert` (a rustls certificate resolver, re-reads the files every 30 s);
  - `TlsListener` (an `axum::serve` listener; one task per handshake, 10 s timeout);
  - `server_config`;
  - `http_client(ca_file)`, which trusts only that file, or nothing.
- `dispatcher serve`: `TLS_CERT_FILE`, `TLS_KEY_FILE`, `TLS_RELOAD_SECS`.
- `ControlClient::with_ca`. The MCP transport uses the same client (`StreamableHttpClientTransport::with_client`).
- Relay: `DISPATCHER_CA_FILE`. Agent loop and probe: `DISPATCHER_CA_FILE`, https defaults.
- `sandbox_protocol::install_crypto_provider()`: one provider (`ring`) for the workspace.

**Checks:** `scripts/tls-verify.sh`, `task tls:verify` (in `task up` after `dispatcher:verify`). `dispatcher-verify`, `agent-verify`, `workspace-verify` and `schedule-verify` now use https. Auth checks verify against the CA. Network checks use `-k`, so that `000` still means "no connection".

## Problems found on the way

1. **No system roots in `scratch` images.** reqwest's platform verifier fails to build any client when it finds no system CA certificates. The agent loop crashed at startup, from its plain-HTTP Ollama client. Every client now uses `tls_certs_only`: the CA bundle, or an empty list for plain-HTTP-only clients.
2. **reqwest needs a crypto provider for any client** with `rustls-no-provider`, TLS or not. Enabling reqwest's default `rustls` feature would add aws-lc-rs next to kube-rs's `ring`, and then rustls cannot pick a process default. Instead, every client constructor installs `ring`.
3. **ALPN `h2` with an HTTP/1.1-only server.** curl negotiated `h2` and then got an EOF. The Rust clients never offer `h2`, so the Rust test passed. ALPN is now `http/1.1` only.
4. **`agent-cli` alone did not compile.** Built with `-p agent-cli`, agent-protocol's reqwest lacked the TLS feature that the workspace build unified in. Its manifest now asks for it.
5. **A check that could not fail.** `openssl s_client` prints "Verify return code: 0 (ok)" even when the server sent no certificate. With TLS off, the chain check passed. It now also requires a certificate in the output.

## Verification

**Rust:** a new integration test, `dispatcher/tests/tls.rs`, uses a test CA from rcgen. It checks:
- a relay and an MCP client over TLS;
- a client trusting another CA is refused;
- plain HTTP to the TLS port fails;
- after `reload()` with a certificate from a new CA, new connections get it, and a fresh client trusting only the old CA fails.

39 tests in total.

**Cluster: `task tls:verify`, 17 checks.**

```
PASS pki: cert-manager and trust-manager HelmReleases ready (True True)
PASS pki: certificate dispatcher-tls ready, issued by ClusterIssuer in-cluster-ca (True in-cluster-ca)
PASS pki: ConfigMap in-cluster-ca in agent-control holds the CA certificate (trust-manager Bundle)
PASS pki: ConfigMap in-cluster-ca in agent-sandboxes holds the CA certificate (trust-manager Bundle)
PASS tls: https verified against the in-cluster CA reaches the control API (401 without a token) (401)
PASS tls: plain HTTP to the control API gets a TLS alert, not HTTP (curl 1) (000 1)
PASS tls: from a sandbox relay, https to the sandbox API works (204 idle) and plain HTTP gets a TLS alert (204 000 1)
PASS tls: a client trusting only public roots refuses the certificate (curl 60) (60)
PASS tls: the right CA but another name (the pod IP) is refused (curl 60) (60)
PASS tls: chain verifies against the CA (Protocol : TLSv1.3, Cipher : AEAD-CHACHA20-POLY1305-SHA256)
PASS tls: issuer is the in-cluster CA (issuer= /CN=rust-agent-sandboxes in-cluster CA)
PASS clients: the agent loop uses https and the CA bundle (...)
PASS clients: sandbox relays use https and the CA bundle (...)
PASS clients: relay of sandbox-mqhck started with TLS
PASS rotation: a new certificate is served within 92s (serial=09C2… -> serial=1DDB…)
PASS rotation: same dispatcher pod, no restart (reloaded from the renewed secret) (dispatcher-78d9df748-499hz 0)
PASS rotation: a session and a tool call through a sandbox relay work after it
```

Rotation deletes the secret; cert-manager issues a new key and certificate; the kubelet updates the mounted files (most of the 60 to 90 s); the dispatcher's next 30 s check picks them up.

**Shown able to fail** (Flux suspended, then restored through Flux):
- `TLS_RELOAD_SECS=1000000`: `FAIL rotation: still serving serial=1DDB… after 240s`.
- TLS env removed (the dispatcher serves plain HTTP): the https, plain-HTTP, trust, name, issuer and rotation checks fail. The chain check failed too, once tightened (problem 5).

**Other checks over https after the change:** `dispatcher:verify` 28/28, `workspace:verify` 28/28, `schedule:verify` 16/16, `agent:verify` 16/16 (the demo with the real model).
