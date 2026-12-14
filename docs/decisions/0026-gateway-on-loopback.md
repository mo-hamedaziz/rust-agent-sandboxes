# ADR-0026: A Cilium Gateway on 127.0.0.1:8443 replaces kubectl port-forward

- Status: Accepted
- Date: 2026-11-29

## Context

`agent-cli` reached the agent loop through `kubectl port-forward`, a process that must run for the duration and that tunnels through the API server. The Kind nodes are containers in the Colima VM, so the host cannot reach Service or pod addresses directly.

## Decision

- **Gateway API:** Cilium 1.20's implementation, with the Gateway API v1.6.3 standard CRDs, which `task cilium:install` applies before Cilium.
- **Host-network mode:**
  - Envoy listens on port 8443 of the worker node, labelled `agents.rust-agent-sandboxes/gateway`.
  - Kind maps that port to **127.0.0.1:8443** on the host (`extraPortMappings` with `listenAddress: 127.0.0.1`), the same way the local registry and the API server are reached.
- **TLS passthrough:**
  - Gateway `agents`, listener `agents.localhost:8443`, protocol TLS, mode `Passthrough`; TLSRoute `agent-loop` to the agent loop's port 8080.
  - Envoy routes by SNI and never sees plaintext.
  - The certificate the client checks is the agent loop's own (ADR-0025).
- **Policy:** the agent loop admits Cilium's reserved `ingress` identity (Envoy) on 8080, beside scheduled runs.
- **CLI:** `agent-cli`'s default URL is `https://agents.localhost:8443`. The port-forward script is gone.

## Consequences

- No tunnel process to keep alive; the address is stable.
- Reachable from this machine only; a check shows the LAN address refused.
- Plain HTTP to 8443 is answered by Envoy itself (404) and never reaches the agent loop.
- Other UIs (Hubble, later kagent) can share the Gateway.
- The port mapping is part of the Kind configuration: changing it means recreating the cluster.

## Alternatives considered

- **NodePort plus a port mapping:** simpler, but one mapped port per service, and no routing by name.
- **LoadBalancer addresses** (cloud-provider-kind, Cilium LB IPAM): they live on Docker's network inside the VM, which the host cannot route to.
- **Tunnels (Cloudflare, Tailscale):** an external service in the path, against "nothing leaves the host".
