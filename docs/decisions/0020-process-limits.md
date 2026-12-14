# ADR-0020: Limit processes in sandboxes with RLIMIT_NPROC, a post-command sweep, and a kubelet PID limit

- Status: Accepted
- Date: 2026-11-27

## Context

Measured in [step 6b](../steps/06b-process-limits.md):
- Under gVisor, each guest process costs about 1 MiB of the pod's memory and about 2 host PIDs (systrap stubs).
- An unlimited fork bomb reaches the pod's memory limit within seconds. The cgroup OOM killer then kills gVisor's kernel, so the whole sandbox, relay included, restarts, and the tool call fails.
- gVisor enforces `RLIMIT_NPROC`.

## Decision

- **`RLIMIT_NPROC` per command:** the executor sets it in the child before `exec` (soft = hard = `MAX_PROCS`, default 256), so commands cannot raise it. 256 is well below what the 512 MiB executor limit could hold (about 450), and leaves room for builds and parallel tools.
- **Sweep after each command:** the executor kills every other process of its user, except itself and PID 1 (tini). This extends the existing "nothing outlives its tool call" rule to processes that left the process group (`setsid`), which would otherwise keep counting against the limit. It is off by default and enabled only in the sandbox template (`SWEEP_USER_PROCESSES=true`), because elsewhere it would kill the user's own processes. The tool calls of one sandbox are sequential (one relay), so the sweep never hits a concurrent command.
- **Limit notice:** a command that hits the limit gets a notice in its result, so the model knows why `fork` failed.
- **`podPidsLimit: 2048`** on every pod (kind `KubeletConfiguration`): a host-level backstop for every pod, sandbox or not.

## Consequences

- A fork bomb fails inside its command, and the sandbox, its workspace and its session survive. Before, the whole sandbox died.
- Commands cannot leave background processes behind, even detached ones. That was already the rule for the process group; it is now complete.
- A legitimate workload needing more than 256 processes at once fails with EAGAIN. `MAX_PROCS` is the knob, in the template.
- `kubectl exec` shells in the executor container run as uid 1001 too. A command finishing while such a shell is open kills it. Debugging shells should use the relay container, as the verify scripts do.
- Changing `podPidsLimit` needs a cluster recreate (or a kubelet restart on each node). `task up` applies it from the kind config.

## Alternatives considered

- **`podPidsLimit` only:** the stubs make it effective, but at the limit gVisor cannot create stubs and its behaviour there is untested. It also gives the model no clear error. It is kept as the backstop, not the main control.
- **Memory limit only (status quo):** contains a fork bomb only by killing the sandbox.
- **`kill(-1, SIGKILL)` for the sweep:** simpler, but it would also signal processes the kernel lets uid 1001 signal in other containers if they shared the user. The `/proc` scan names exactly what it kills, and can be tested.
- **A smaller memory limit:** it would make OOM come sooner, not avoid it.
