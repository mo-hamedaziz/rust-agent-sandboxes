# ADR-0002: Kind on Colima as the local cluster

- Status: Accepted
- Date: 2026-11-26

## Context

The cluster must run on the arm64 development machine at no cost, accept Cilium as the CNI with kube-proxy replacement, accept the gVisor `runsc` runtime through containerd configuration, and be cheap to destroy and recreate. Colima (6 CPU, 12 GiB, `vz`, virtiofs), Docker, kind v0.31.0, kubectl and Helm are already installed.

## Decision

Use **Kind** inside the existing **Colima** VM, with one control-plane node and one worker. Pin the Kind node image by version and digest.

## Consequences

- Known Kind specifics apply: containerd v2 config path for `runsc`, gVisor binaries copied in with `docker cp`, private address ranges (`egress.clusterIsPrivate: true`).
- Rebuilding the cluster takes minutes, which is the simplest way through upgrades that are not in-place (agent-sandbox v0.5 to v1.0).
- Kind nodes share the Colima VM's kernel. gVisor isolates each sandbox, but the nodes are not isolated from each other. Acceptable for a proof of concept.
- Colima avoids Docker Desktop licensing questions.

## Alternatives considered

- **OrbStack Kubernetes:** single node, fixed CNI (no Cilium), paid for commercial use.
- **Docker Desktop Kubernetes:** CNI cannot be replaced; licensing for larger organizations.
- **Colima `--kubernetes` / k3d (k3s):** bundles flannel, kube-proxy, Traefik and ServiceLB that must be stripped out; different containerd template for `runsc`; no prior art for this setup.
- **minikube:** has a gVisor add-on, but it does not track current gVisor releases; heavier.
- **Lima VMs with kubeadm or k3s:** a real kernel per node, but much more setup for little gain at this stage.
