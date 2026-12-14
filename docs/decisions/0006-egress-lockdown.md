# ADR-0006: Lock sandbox and dispatcher egress to api.anthropic.com

- Status: Superseded by [ADR-0010](0010-sandbox-egress-dispatcher-only.md)
- Date: 2026-11-26

## Context

Off GKE, the `cma-sandboxes` chart's only egress mode is `publicInternet`. It creates `cma-sandbox-internet`, which allows all public IPv4. Because NetworkPolicies are additive, a stricter policy of our own cannot narrow it. A prompt-injected `curl` in a sandbox could reach any public host. The chart also leaves the dispatcher's egress open, although the dispatcher holds the environment key.

## Decision

1. Delete `cma-sandbox-internet` with a kustomize `$patch: delete`, without forking the chart.
2. Add a `CiliumNetworkPolicy` allowing sandbox pods `toFQDNs: api.anthropic.com` on TCP 443, plus DNS to kube-dns with an L7 `dns` rule.
3. Add a `CiliumNetworkPolicy` for the dispatcher allowing only `api.anthropic.com:443`, the Kubernetes API server (`toEntities: kube-apiserver`) and DNS. Ingress from sandboxes stays as the chart defines it.
4. Automate the proof: a task runs probes from a gVisor pod with the sandbox labels and must show `api.anthropic.com` reachable while `example.com`, `api.github.com` and `1.1.1.1` are blocked; then swaps the allowed name to `api.github.com` and expects the result to invert. The task fails if any check disagrees.

## Consequences

- A sandbox can only talk to Anthropic and the dispatcher.
- The dispatcher's allow list must be verified against what the binary actually needs; if it breaks, the step 3 log records what was added.
- DNS stays open (`matchPattern: "*"`), because `toFQDNs` learns IPs from DNS answers. A tighter pattern (only `api.anthropic.com` and cluster names) will be tried in step 3.
- The negative control temporarily changes a live policy; it runs in a dedicated verify namespace, not against real sandboxes.

## Alternatives considered

- **Plain NetworkPolicy with IP blocks:** Anthropic's IPs can change; FQDN policies follow DNS.
- **Forking the chart:** more maintenance than a five-line kustomize patch.
- **`fqdnGke` egress mode:** GKE only.
