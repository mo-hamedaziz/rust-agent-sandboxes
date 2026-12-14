# ADR-0012: Split each sandbox pod into a relay and an executor container

- Status: Accepted
- Date: 2026-11-27

## Context

[ADR-0009](0009-own-agent-runtime-in-rust.md) planned one `sandbox-worker` process per sandbox pod. That process would both:

- **hold the pod's identity token**, which proves "I am sandbox pod X" to the dispatcher;
- **run the model's commands**.

Model-written commands are untrusted. With one process, `bash` could read the token, then poll the dispatcher itself or keep the token after the session.

Anthropic's `cma-sandboxes` chart avoids this with two containers (see [architecture.md](../architecture.md#reference-the-cma-sandboxes-chart)):

- **`fetch`** (uid 1000) holds the token and collects the work item.
- **`worker`** (uid 1001) runs the tools and holds nothing the dispatcher accepts.

## Decision

Every sandbox pod runs the same `sandbox-worker` image as two containers.

| Container | User | Mounts | Does |
|---|---|---|---|
| `relay` | 1000 | Projected service-account token (audience `agent-dispatcher`, 600 s) | Long-polls the dispatcher, forwards each tool call to the executor, posts the result back |
| `executor` | 1001:1001 | `/workspace` (emptyDir, 1 GiB), `/tmp` (memory, 64 MiB); **no token** | Runs `bash`, `read`, `write`, `edit`, `glob`, `grep` in `/workspace` |

- **Transport:** the executor listens on the pod's loopback, `127.0.0.1:7070`. The relay sends one JSON line per tool call and reads one JSON line back.
- **Why not a Unix socket:** under gVisor, each container sees its own copy of a shared `emptyDir`, unless runsc mount hints (`dev.gvisor.spec.mount.*` pod annotations) are enabled. A socket created by one container was invisible to the other. Enabling the hints requires containerd to pass pod annotations to runsc (`pod_annotations`), which means changing the kind containerd config and recreating the cluster. The pod's network namespace is shared in every runtime.
- **Code:** one binary (`sandbox-worker relay`, `sandbox-worker executor`), so the two halves cannot drift apart in version.

## Consequences

- Model-written commands cannot read the token. Verified by `task sandbox:verify`: the executor has no `/var/run/secrets`.
- Any process in the pod can connect to `127.0.0.1:7070`, including commands run by the executor itself. That only gives them the tools they already have. Nothing outside the pod can reach the pod's loopback.
- Commands can still reach the dispatcher over the network, because the pod's egress allows it. Without a token, the dispatcher will reject them (step 4).
- `fsGroup: 1000` adds group 1000 to the executor's supplementary groups. It grants nothing, because the token is not mounted there.
- Two containers cost a little more memory per sandbox. The relay is limited to 64 MiB.

## Alternatives considered

- **One process holding the token (ADR-0009 as written):** the token is readable by `bash`. Rejected.
- **One container, with the tools run under a different user:** switching users needs `CAP_SETUID`, which the restricted Pod Security Standard forbids.
- **Unix socket on a shared `emptyDir` with gVisor mount hints:** works, but ties the design to runsc-specific annotations and a containerd config change. Kept as an option if loopback ever becomes a problem.
- **Unix socket plus `shareProcessNamespace`:** shares more than needed. The executor could see the relay's processes and environment.
