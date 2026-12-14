# ADR-0025: TLS on the agent loop, from the in-cluster CA

- Status: Accepted
- Date: 2026-11-29
- Extends: [ADR-0023](0023-tls-to-the-dispatcher.md)

## Context

After step 7c, the hops into the agent loop were still plain HTTP: scheduled runs, and `agent-cli` through the port-forward. Since ADR-0024 they carry bearer tokens.

## Decision

- **Server:** cert-manager issues `agent-loop-tls` from the in-cluster CA, for `agent-loop.agent-control.svc[.cluster.local]` and `agents.localhost`. The agent loop serves https only with it, reusing `dispatcher::tls`: the reloading certificate, the TLS listener, HTTP/1.1. The readiness probe uses HTTPS.
- **Clients trust only the in-cluster CA:**
  - scheduled runs (`--ca-file` on the ConfigMap `in-cluster-ca`);
  - `agent-cli` (the same ConfigMap, read with kubectl unless `--ca-file` is given).
- **`agent-cli` connecting by name:** it can connect to a different address than the URL's host (`--connect-to`), and it sends `*.localhost` to 127.0.0.1 itself. The certificate's name is checked either way.

## Consequences

- Every hop that carries a token or a prompt is encrypted and authenticates its server. Only agent loop → Ollama on the host remains plain HTTP, with no token on it.
- Clients need the CA. The CLI fetches it with the same kubeconfig it already needs for tokens.

## Alternatives considered

- **Terminating TLS at the Gateway (ADR-0026):** it would leave the hop from the Gateway to the agent loop, and in-cluster callers such as scheduled runs, in plain HTTP.
