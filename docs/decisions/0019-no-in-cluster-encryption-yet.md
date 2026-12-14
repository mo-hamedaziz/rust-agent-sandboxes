# ADR-0019: No in-cluster encryption for now; plain HTTP between pods, documented

- Status: Superseded by [ADR-0023](0023-tls-to-the-dispatcher.md)
- Date: 2026-11-27

> Note (2026-11-27, step 7c): superseded by ADR-0023. The dispatcher's two APIs now use TLS from an in-cluster CA. The text below is kept as written.

## Context

All in-cluster traffic is plain HTTP: relay → dispatcher, agent loop → dispatcher, agent loop → Ollama. Two of those hops carry bearer tokens. Step 6 was to decide whether to add TLS (application or mesh) or Cilium transparent encryption (WireGuard or IPsec).

Facts of this setup:

- Every workload runs on the single worker node. The control plane is tainted, and pod-to-pod traffic never leaves that node.
- Cilium's transparent encryption (WireGuard) encrypts traffic **between nodes**. Traffic between pods on the same node is not encrypted, so here it would protect nothing.
- Anyone who can read traffic on the node (root on the Kind node container or the Colima VM) can also read every service-account token from the kubelet's directories and every pod's memory. Encryption would not change what such an attacker can do.
- The tokens are short-lived (10 minutes), audience-bound, and pod-bound. A sandbox's token is only good for its own session on the sandbox API.
- Application TLS needs a CA, certificate issuance and rotation (cert-manager or hand-rolled), trust distribution to three clients, and a `rustls` crypto provider in two more binaries.
- The hop to Ollama leaves the cluster through the Colima gateway to the host's loopback. TLS there would need Ollama behind a terminating proxy.

## Decision

- No in-cluster encryption in this proof of concept. Plain HTTP stays, and it is listed in the README limitations.
- Revisit when the cluster has workloads on more than one node, or before running the design anywhere but a single development machine. Cilium WireGuard, one Helm value, is the first step then, followed by application TLS on the dispatcher's ports if needed.

## Consequences

- Nothing to operate for certificates. The binaries stay small (`scratch` images, no system CA bundle).
- A reader with node root could see tokens in transit. They could already take them from disk, so the exposure does not grow.
- The decision is tied to the single-node layout. Adding a worker node invalidates its first premise.

## Alternatives considered

- **Cilium WireGuard now:** costs one setting and some CPU, but protects no traffic in this layout.
- **cert-manager plus TLS on 8080 and 8081:** real protection only against an attacker who can sniff but not read files, a threat this setup does not have. More moving parts in every step.
- **A service mesh (Istio ambient, Linkerd):** far beyond the scope and memory budget of a single-machine proof of concept.
