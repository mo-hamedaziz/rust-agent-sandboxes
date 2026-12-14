# Step 1: cluster platform

- Date: 2026-11-26
- Status: Done

## Goal

A local Kubernetes cluster that meets every prerequisite of the `cma-sandboxes` chart, with everything above the bootstrap layer reconciled by Flux:

- Kubernetes 1.30+
- the upstream agent-sandbox controller with extensions
- a sandboxed `RuntimeClass` (gVisor)
- a CNI that enforces NetworkPolicy (Cilium)

## What was built

| Layer | Component | How |
|---|---|---|
| Bootstrap | Kind cluster `claude-sandboxes`: 1 control plane + 1 worker, Kubernetes v1.37.0, containerd 2.3.4 | `task cluster:create`, [kind-config.yaml](../../kubernetes/cluster/kind-config.yaml) |
| Bootstrap | Local OCI registry `kind-registry` (`registry:3`, by digest): `localhost:5001` on the host, `kind-registry:5000` on the `kind` network, data in the `kind-registry-data` volume | `task registry:up`, `task registry:hosts` |
| Bootstrap | Cilium 1.20.1, kube-proxy replacement, `socketLB.hostNamespaceOnly=true` | `task cilium:install`, [cilium-values.yaml](../../kubernetes/cluster/cilium-values.yaml) |
| Bootstrap | gVisor release-20261102.0 (`runsc` + containerd shim), sha512-verified, copied to both nodes | `task gvisor:install` |
| Bootstrap | Flux v2.10.1: source, kustomize, helm and notification controllers | `task flux:install` |
| Bootstrap | `OCIRepository platform` + `Kustomization platform` | `task flux:bootstrap`, [kubernetes/flux/platform.yaml](../../kubernetes/flux/platform.yaml) |
| Flux | `RuntimeClass gvisor` (handler `runsc`) | [kubernetes/platform/gvisor-runtimeclass.yaml](../../kubernetes/platform/gvisor-runtimeclass.yaml) |
| Flux | agent-sandbox controller + extensions v1.0.1 (controller image by digest), via a `GitRepository` and a nested `Kustomization` | [kubernetes/platform/agent-sandbox.yaml](../../kubernetes/platform/agent-sandbox.yaml) |
| Flux | `cma-verify` namespace (PSS restricted) with a DNS-only egress policy | [kubernetes/platform/verify.yaml](../../kubernetes/platform/verify.yaml) |
| Task | One-shot gVisor probe pod | `task verify`, [kubernetes/verify/probe.yaml](../../kubernetes/verify/probe.yaml) |

Everything runs with one command: `task up`. `task down` deletes the cluster and keeps the registry.

## How reconciliation works

1. `task push:platform` runs `flux push artifact` on `kubernetes/platform`. The artifact is tagged with the short commit SHA (with `-dirty` if that folder has uncommitted changes), then tagged `latest`. Source URL and revision are recorded in the artifact's metadata.
2. `OCIRepository platform` polls `oci://kind-registry:5000/claude-agent-sandboxes/platform:latest` every minute. `task push:platform` also asks Flux to reconcile immediately.
3. `Kustomization platform` applies the tree with `prune: true` and `wait: true`. Every 10 minutes it re-applies the artifact, which corrects drift. It also creates the nested `agent-sandbox` source and Kustomization.

## Results

`task up` passed on the first run:

```
NAME          REVISION              SUSPENDED  READY  MESSAGE
agent-sandbox v1.0.1@sha1:3e77ccba  False      True   Applied revision: v1.0.1@sha1:3e77ccba
platform      latest@sha256:f6df639d False     True   Applied revision: latest@sha256:f6df639d

PASS gvisor: guest kernel is gVisor (4.19.0-gvisor)
PASS dns: ClusterIP DNS reachable and allowed by policy
PASS egress: api.anthropic.com blocked by NetworkPolicy
PASS egress: 1.1.1.1 blocked by NetworkPolicy
```

**Drift test.** `kubectl delete runtimeclass gvisor`, then `flux reconcile kustomization platform`: Flux recreated the RuntimeClass from the artifact. Without the manual reconcile it is restored within the 10-minute interval.

**Footprint at idle:**

| Container | Memory |
|---|---|
| Control plane node | ~958 MiB |
| Worker node | ~679 MiB |
| Registry | ~14 MiB |

That is about 1.6 GiB of the Colima VM's 12 GiB.

## Choices in this step

| Choice | Why |
|---|---|
| Kind node image pinned: `kindest/node:v1.37.0@sha256:a1ed56cf…` | Reproducible |
| `socketLB.hostNamespaceOnly=true` in the values file at install time | gVisor pods reach ClusterIPs; one install, no restart |
| [cilium-values.yaml](../../kubernetes/cluster/cilium-values.yaml) and a self-contained Taskfile | The repository runs on its own |
| Hubble relay and UI off | Saves memory; turned on in step 5 |
| RuntimeClass and agent-sandbox reconciled by Flux from the local OCI registry | [ADR-0003](../decisions/0003-flux-with-local-oci-registry.md) |
| Probe checks gVisor, DNS, egress by name and by raw IP (`1.1.1.1`), prints the guest kernel, reports every check before exiting | Clear evidence |
| Colima, checked by `task check` | [ADR-0002](../decisions/0002-kind-on-colima.md) |

## Problems and decisions during the step

1. **kind v0.31.0 was a year old.** Its default node image is Kubernetes 1.35.0, and it does not list a v1.37 image. kind was upgraded to v0.33.0 (Homebrew, released 2026-08-26), whose default image is v1.37.0. The only breaking change in v0.33.0's release notes is the new default image.
2. **Registry image.** `registry:3` (distribution v3) pinned by digest instead of the older `registry:2`.
3. **Pods resolve the registry by container name.** `kind-registry:5000` resolved from the Flux source-controller pod without extra DNS configuration. CoreDNS forwards to the node's resolver, which is Docker's embedded DNS on the `kind` network.
4. **The first artifact was tagged `0b94240-dirty`**, because `task up` ran before step 1 was committed. After the commit, `task push:platform` publishes a clean tag.
5. **Flux installs its own NetworkPolicies** in `flux-system` (`allow-egress`, `allow-scraping`, `allow-webhooks`). They do not restrict egress to the registry or GitHub.

## Commands

```bash
task up              # everything in this step, then verify
task verify          # rerun the probe
task push:platform   # publish kubernetes/platform and reconcile now
flux get kustomizations
flux get sources oci
task down            # delete the cluster (registry kept)
task registry:down   # remove the registry container (volume kept)
```

## Next

Step 2: Anthropic resources. Install the `ant` CLI, create the `self_hosted` environment and the Haiku 5.5 agent, and store the API key and the environment key in the macOS Keychain.
