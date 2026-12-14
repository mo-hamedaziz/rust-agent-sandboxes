# ADR-0023: TLS on both dispatcher APIs, from an in-cluster CA (cert-manager, trust-manager)

- Status: Accepted
- Date: 2026-11-27
- Supersedes: [ADR-0019](0019-no-in-cluster-encryption-yet.md)

## Context

[ADR-0019](0019-no-in-cluster-encryption-yet.md) left in-cluster traffic in plain HTTP. Every workload ran on one node, where an attacker able to read pod traffic could read the tokens from disk too, and it deferred encryption to a multi-node setup. Step 7 brings encryption forward, for the hops that carry bearer tokens: relay → dispatcher sandbox API (8080), and agent loop → dispatcher control API and MCP (8081). Cilium's WireGuard or IPsec encrypts traffic between nodes only, so on one node it protects nothing. TLS in the application does, on one node or many, and it also authenticates the dispatcher to its clients.

## Decision

- **PKI with cert-manager and trust-manager**, installed by Flux in the platform layer (Helm charts, pinned):
  - a self-signed ClusterIssuer bootstraps the CA `rust-agent-sandboxes in-cluster CA` (ECDSA P-256, 1 year, in `cert-manager`);
  - a CA ClusterIssuer `in-cluster-ca` signs the dispatcher's certificate `dispatcher-tls` (`dispatcher.agent-sandboxes.svc[.cluster.local]`, ECDSA P-256, 30 days, renewed 10 days before, new key each time);
  - a trust-manager `Bundle` publishes the CA certificate as ConfigMap `in-cluster-ca` (key `ca.crt`) to the namespaces labelled `agents.rust-agent-sandboxes/trust=in-cluster-ca`: `agent-control` and `agent-sandboxes`. No public CA package.
- **The dispatcher serves https only**, on both ports, with rustls (`ring`, TLS 1.2 and 1.3, ALPN `http/1.1`). It reads the mounted secret and checks it every 30 s (`TLS_RELOAD_SECS`). A renewed certificate is served to new connections without a restart. Without `TLS_CERT_FILE` it serves plain HTTP; the Rust tests and nothing in the cluster use that.
- **Clients trust only the in-cluster CA:** the relay (`DISPATCHER_CA_FILE`, ConfigMap mounted in the relay container only), the agent loop, and the probe. They never use the system's roots. A client without a CA file trusts nothing and can only speak plain HTTP; the images are `scratch` and have no system roots anyway.
- **One crypto provider:** rustls with `ring`, which kube-rs already uses. Every reqwest client is built with `rustls-no-provider`, after `install_crypto_provider()`.
- **No client certificates:** the callers are already authenticated by their service-account tokens (TokenReview), now sent inside TLS.

## Consequences

- The tokens and the tool calls (commands, file contents) between sandboxes, the agent loop and the dispatcher are encrypted, and the clients authenticate the dispatcher by name.
- Two more components run: cert-manager (3 pods) and trust-manager (1 pod), from public images pinned by chart version.
- **Still plain HTTP:**
  - agent loop → Ollama: on the host, reached through the Colima gateway, carries no token ([ADR-0011](0011-ollama-through-colima-gateway.md));
  - scheduled runs → agent loop: carries the prompt but no token ([ADR-0022](0022-scheduled-runs.md));
  - `agent-cli` → agent loop over `kubectl port-forward`: the port-forward runs inside the API server's TLS connection.
- If the CA is renewed (yearly), the bundle changes and the clients read it at startup only. Pods started before the renewal fail to trust the new certificate until they restart. A one-year CA is far beyond the PoC's life; noted for later.
- Debugging with curl needs `--cacert` (the verify scripts do so) or `-k`.

## Alternatives considered

- **Cilium WireGuard or IPsec:** encrypts traffic between nodes only. On one node it does nothing ([ADR-0019](0019-no-in-cluster-encryption-yet.md)).
- **A service mesh (Istio ambient, Linkerd) for mTLS:** much more machinery, and gVisor sandboxes complicate sidecars and node agents. Our own code already terminates the connections.
- **Cilium mutual authentication (SPIRE):** beta, and it authenticates without encrypting unless combined with WireGuard. Not a fit for one node.
- **The dispatcher generating its own self-signed certificate:** clients would need its public key distributed somehow, and the dispatcher would need write access to ConfigMaps in other namespaces. cert-manager and trust-manager do exactly this, declaratively.
- **cert-manager without trust-manager, with a second Certificate in `agent-control` only to obtain `ca.crt`:** it works, but it issues certificates nobody uses as a way to copy the CA. trust-manager is the intended tool.
- **A `ClusterTrustBundle` projected volume:** the Kubernetes-native way to distribute a CA, but still beta behind a feature gate, and it needs a signer controller to populate it.
