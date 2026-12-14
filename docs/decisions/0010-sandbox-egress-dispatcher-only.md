# ADR-0010: Sandbox egress limited to the dispatcher

- Status: Accepted
- Date: 2026-11-26
- Supersedes: [ADR-0006](0006-egress-lockdown.md)

## Context

ADR-0006 locked sandbox egress to `api.anthropic.com` because Anthropic's sandbox worker had to send tool results there. With the project's own runtime ([ADR-0009](0009-own-agent-runtime-in-rust.md)), sandboxes only need to reach the dispatcher. The model is reached by the agent loop only.

## Decision

| Pod | Egress allowed | Ingress allowed |
|---|---|---|
| Sandbox pods | The dispatcher's port only. No DNS if the dispatcher can be reached by a fixed address; otherwise DNS restricted to the dispatcher's service name with a Cilium L7 DNS rule | None |
| Dispatcher | Kubernetes API server (`toEntities: kube-apiserver`), DNS | Sandbox pods and the agent loop, on its ports |
| Agent loop | The dispatcher, the Ollama endpoint on the host, DNS | Clients (the CLI through a port-forward) |

Each policy is proven by an automated negative-control task that must fail closed: from a gVisor pod with the sandbox labels, the dispatcher is reachable and the internet, the Ollama endpoint, the agent loop and the Kubernetes API are not.

## Consequences

- Stronger than an allowlist: a sandbox has no route to the internet at all, so a prompt-injected `curl` gets nowhere, and DNS exfiltration is closed or limited to one name.
- The agent's `curl https://example.com` check must time out or fail to resolve.
- Anything that needs network access inside a sandbox (package installs) is out of scope by design.

## Alternatives considered

- **Keep an FQDN allow list for package mirrors:** useful for real coding agents, unnecessary for this proof of concept; can be added per environment later.
