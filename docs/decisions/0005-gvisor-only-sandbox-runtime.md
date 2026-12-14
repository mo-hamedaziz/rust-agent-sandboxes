# ADR-0005: gVisor as the only sandbox runtime

- Status: Accepted
- Date: 2026-11-26

## Context

The `cma-sandboxes` chart requires a sandboxed `RuntimeClass`. Agent Substrate and kagent can use gVisor or a microVM (Cloud Hypervisor, Kata, Firecracker). MicroVMs inside the Colima VM would need nested virtualization, which the development machine's hypervisor does not provide.

## Decision

Use **gVisor** (`runsc`, systrap platform) as the only sandbox runtime, registered as `RuntimeClass gvisor`. Do not plan for microVM runtimes on this machine.

## Consequences

- Matches the chart's expectations.
- gVisor's user-space network stack bypasses Cilium's socket load-balancing; Cilium needs `socketLB.hostNamespaceOnly=true` (see [architecture](../architecture.md#gvisor-and-cilium-socket-load-balancing)).
- gVisor reports kernel `4.19.0-gvisor` and `Starting gVisor...` in `dmesg`, which the verify probe uses as proof.
- Future Agent Substrate work is limited to its gVisor mode.

## Alternatives considered

- **Kata Containers / Firecracker / Cloud Hypervisor:** need `/dev/kvm` in the VM; impossible on M2.
- **runc (no sandbox):** rejected by the chart, and defeats the purpose.
