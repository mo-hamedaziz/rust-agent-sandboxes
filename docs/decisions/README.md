# Architecture decision records

One file per decision, numbered in order. A record is never rewritten after it is accepted: to change a decision, add a new record that supersedes it and set the old one's status to `Superseded by ADR-NNNN`.

| ADR | Title | Status | Date |
|---|---|---|---|
| [0001](0001-claude-managed-agents-self-hosted.md) | Use Claude Managed Agents with a self-hosted environment | Superseded by 0008 | 2026-11-26 |
| [0002](0002-kind-on-colima.md) | Kind on Colima as the local cluster | Accepted | 2026-11-26 |
| [0003](0003-flux-with-local-oci-registry.md) | Flux with a local OCI registry for reconciliation | Accepted | 2026-11-26 |
| [0004](0004-rust-for-own-components.md) | Rust for the project's own components | Superseded by 0009 | 2026-11-26 |
| [0005](0005-gvisor-only-sandbox-runtime.md) | gVisor as the only sandbox runtime | Accepted | 2026-11-26 |
| [0006](0006-egress-lockdown.md) | Lock sandbox and dispatcher egress to api.anthropic.com | Superseded by 0010 | 2026-11-26 |
| [0007](0007-no-tilt.md) | No inner-loop tool (Tilt) | Accepted | 2026-11-26 |
| [0008](0008-free-local-model.md) | Use a free local model through Ollama instead of Claude Managed Agents | Accepted | 2026-11-26 |
| [0009](0009-own-agent-runtime-in-rust.md) | Own agent runtime in Rust: loop, dispatcher, sandbox worker | Accepted | 2026-11-26 |
| [0010](0010-sandbox-egress-dispatcher-only.md) | Sandbox egress limited to the dispatcher | Accepted | 2026-11-26 |
| [0011](0011-ollama-through-colima-gateway.md) | Expose Ollama to the cluster through the Colima gateway, guarded by Cilium | Accepted; extended by 0038 | 2026-11-27 |
| [0012](0012-sandbox-pod-relay-executor-split.md) | Split each sandbox pod into a relay and an executor container | Accepted | 2026-11-27 |
| [0013](0013-images-built-in-colima-pinned-by-digest.md) | Build images in Colima, push to the local registry, pin by digest in git | Accepted; released images superseded by 0038 | 2026-11-27 |
| [0014](0014-mit-license.md) | MIT License for the project's own code | Superseded by 0016 | 2026-11-27 |
| [0015](0015-dispatcher-apis-and-identity.md) | Dispatcher with two APIs, service-account identity, and an MCP endpoint per session | Accepted | 2026-11-27 |
| [0016](0016-apache-2.0-license.md) | Apache License 2.0 for the whole repository | Accepted; its adapted-files part superseded by 0032 | 2026-11-27 |
| [0017](0017-agent-loop-design.md) | Agent loop: a sessions API with event stream, tools taken from MCP, reached by port-forward only | Accepted | 2026-11-27 |
| [0018](0018-session-lifecycle.md) | Session lifecycle: three layers of cleanup, and a session bound to one pod | Accepted | 2026-11-27 |
| [0019](0019-no-in-cluster-encryption-yet.md) | No in-cluster encryption for now; plain HTTP between pods, documented | Superseded by [0023](0023-tls-to-the-dispatcher.md) | 2026-11-27 |
| [0020](0020-process-limits.md) | Limit processes in sandboxes with RLIMIT_NPROC, a post-command sweep, and a kubelet PID limit | Accepted | 2026-11-27 |
| [0021](0021-named-workspaces-on-lent-pvcs.md) | Named workspaces on dispatcher-owned PVCs, lent to the sandbox for one session at a time | Accepted | 2026-11-27 |
| [0022](0022-scheduled-runs.md) | Scheduled runs: a CronJob running agent-cli against the agent loop, admitted by label | Accepted | 2026-11-27 |
| [0023](0023-tls-to-the-dispatcher.md) | TLS on both dispatcher APIs, from an in-cluster CA (cert-manager, trust-manager) | Accepted | 2026-11-27 |
| [0024](0024-agent-loop-authentication-and-delegation.md) | Authenticate the agent loop's callers with service-account tokens; owners are people, down to the dispatcher | Accepted | 2026-11-29 |
| [0025](0025-tls-on-the-agent-loop.md) | TLS on the agent loop, from the in-cluster CA | Accepted | 2026-11-29 |
| [0026](0026-gateway-on-loopback.md) | A Cilium Gateway on 127.0.0.1:8443 replaces kubectl port-forward | Accepted | 2026-11-29 |
| [0027](0027-durable-sessions.md) | Durable sessions in SQLite on the agent loop's own volume | Accepted | 2026-11-29 |
| [0028](0028-web-ui.md) | A web UI rendered in Rust by the agent loop, opened through a local proxy | Accepted | 2026-11-29 |
| [0029](0029-quay-pull-through-cache.md) | A pull-through cache for quay.io in Colima | Accepted | 2026-11-29 |
| [0030](0030-interoperability-over-kagent.md) | Step 9 is interoperability over standard MCP; kagent and Agent Substrate are deferred | Accepted | 2026-12-01 |
| [0031](0031-mcp-for-any-client.md) | Any MCP client gets one sandbox per MCP session, through the agent loop and `agent-cli mcp` | Accepted | 2026-12-01 |
| [0032](0032-original-work-only.md) | Every file is original work; no third-party attribution | Accepted | 2026-12-05 |
| [0033](0033-model-optional.md) | The model is optional: `MODEL=none` runs the platform for MCP clients only | Accepted | 2026-12-06 |
| [0034](0034-egress-proxy.md) | An egress proxy is the sandboxes' only way out: per-session token check, allow-list, TLS name, byte cap, audit | Accepted | 2026-12-08 |
| [0035](0035-egress-profiles.md) | Egress profiles (`none`, `packages`, `git`) in a ConfigMap, chosen per session; the dispatcher returns their hosts and cap to the egress proxy | Accepted | 2026-12-09 |
| [0036](0036-workspace-sync.md) | Workspace sync: a gzip-compressed tar through the agent loop and the dispatcher, unpacked or packed in a short session; no links, nothing outside the folder, capped | Accepted | 2026-12-09 |
| [0037](0037-public-repository-fresh-history.md) | Public repository with a fresh history: one commit in a new GitHub repository, the old one kept private as an archive; release binaries without the home folder | Accepted | 2026-12-14 |
| [0038](0038-linux-and-published-images.md) | Linux hosts, and images published to ghcr.io: the host address as a setting, portable commands, multi-arch images built by a manual workflow, a manual Linux proof | Accepted | 2026-12-14 |
| [0039](0039-openai-compatible-model-api.md) | OpenAI-compatible model API: `MODEL_API=ollama\|openai`, one transcript form converted per dialect, key from a Secret, hosted providers documented not set up | Accepted | 2026-12-14 |

## Template

```markdown
# ADR-NNNN: Title

- Status: Proposed | Accepted | Superseded by ADR-NNNN
- Date: YYYY-MM-DD

## Context
What problem or constraint forces a decision.

## Decision
What we do.

## Consequences
What gets easier, what gets harder, what we must watch.

## Alternatives considered
Each option and why it lost.
```
