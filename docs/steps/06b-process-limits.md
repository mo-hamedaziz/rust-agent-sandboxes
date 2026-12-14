# Step 6b: process limits in sandboxes (v0.1.1)

- Date: 2026-11-27
- Status: Done

## Question

v0.1.0 listed "no PID limit in sandboxes" as a limitation and assumed the fix was the kubelet's `podPidsLimit`. Under gVisor, though, guest processes live inside gVisor's own kernel, so it was not clear that a host-side PID limit would count them at all. Before choosing a fix, the behaviour was measured.

## Experiments

All through the real tool path: `sandbox-worker call bash` in the relay container, over the pod loopback, into the executor. The observer sampled three things: guest processes from inside gVisor (`/proc`), the pod cgroup's `pids.current` and `memory.current` on the node, and the node as a whole.

### Baseline

| Measure | Value |
|---|---|
| Sandbox pod `pids.max` | `max` (no limit) |
| `pids.current` | 68: gVisor's own host threads |
| Pod memory limit | 576 MiB (executor 512 + relay 64) |
| Node | about 800 MiB used, 9.4 GiB available |

### 1. 500 background `sleep`s

| t | Guest processes | Host PIDs (pod) | Pod memory |
|---|---|---|---|
| 1 s | 127 | 335 | 144 MiB |
| 3 s | 504 | 1084 | 517 MiB |
| 13 s | 507 | 1086 | 536 MiB |
| after | 4 | 1086 | 171 MiB |

**Findings:**
- **Guest processes do show on the host:** about 2 host PIDs each, because gVisor's systrap platform creates host stubs per address space. A kubelet PID limit would apply.
- **Memory:** each guest process costs about 1 MiB of the pod's memory, so 500 processes come close to the 576 MiB limit.
- **Cleanup:** the tool's process-group kill removed the guest processes after the command. gVisor keeps its host stubs pooled, so host PIDs stay at about 1,086.

### 2. A real fork bomb (`bomb() { bomb | bomb & }; bomb`), before hardening

- **Node impact:** within about 4 s the node jumped from about 800 MiB to 1.9 GiB, and from about 520 to 2,597 PIDs.
- **What died:** the cgroup OOM killer killed `gvisor_sentry`, gVisor's kernel (`dmesg`: `Memory cgroup out of memory: Killed process … (gvisor_sentry)`). Both containers ended `OOMKilled` (exit 137) and restarted.
- **The call:** it failed (`urpc method "containerManager.WaitPID" failed: EOF`), because the relay died with the sandbox. In a real session the model's call would have hung until its timeout.
- **Containment:** the node was back to normal by second 6. The other sandbox kept answering, and the dispatcher stayed ready throughout.

So the memory limit was the only thing containing a fork bomb, and it did so by killing the whole sandbox.

### 3. Does gVisor enforce `RLIMIT_NPROC`?

`ulimit -u 64`, then start 200 `sleep`s:
- the user's processes stopped at the limit (65 seen, including the counting shell);
- every further fork failed with `fork: Resource temporarily unavailable`;
- the sandbox was unaffected.

**Yes, gVisor enforces it.**

## Decision

Two layers ([ADR-0020](../decisions/0020-process-limits.md)):

1. **Executor:** every command runs with `RLIMIT_NPROC` set to `MAX_PROCS` (256, soft and hard). At about 1 MiB per guest process, 256 stays well below the 512 MiB executor limit, so a fork bomb gets EAGAIN instead of reaching the OOM killer. After every command, the executor kills every other process of its user (uid 1001), except itself and the container's init (`SWEEP_USER_PROCESSES=true`). The limit counts all of the user's processes, so a process that escaped the process group with `setsid` would otherwise hold slots and starve later commands. When a command hits the limit, the tool result says so: `[the sandbox allows 256 processes at a time; the command hit that limit]`.
2. **Kubelet:** `podPidsLimit: 2048` on every pod (kind `KubeletConfiguration` patch), a host-level backstop for any pod. A sandbox at 256 guest processes uses about 600 host PIDs; platform pods use under 30.

## Result: the same fork bomb after hardening

| | Before | After |
|---|---|---|
| Sandbox | `OOMKilled`, both containers restarted | No restart |
| Tool call | Failed (relay died) | Returned normally, with the limit notice |
| Node at peak | +1.1 GiB, 2,597 PIDs | +200 MiB, about 1,050 PIDs |
| Other sandbox, dispatcher | Unaffected | Unaffected |
| Next call in the same sandbox | n/a | Works; leftovers swept (6 uid-1001 processes, all expected) |

## Permanent checks

`task sandbox:verify` gained five checks (19 in all):
- the pod's `pids.max` is 2048;
- `ulimit -u` is 256, soft and hard;
- a fork bomb returns with the limit notice and **no container restart**;
- the next call answers;
- a `setsid sleep` started by one command is gone after it.

**Shown able to fail:** with the template temporarily patched (`MAX_PROCS=0`, `SWEEP_USER_PROCESSES=false`, Flux suspended), 4 of the 5 checks failed, as they should:
- the `ulimit` value was wrong;
- the fork bomb killed the sandbox;
- the next call failed;
- the escapee survived.

The kubelet check, a separate layer, still passed. That run also showed that a restart takes a few seconds to appear in the pod status, so the check now waits up to 10 s before comparing restart counts.

Rust: `bash_runs_under_the_process_limit` checks that the limit is applied. `sweep_kills_the_users_other_processes_only` runs against a fake `/proc`: it must spare init, the executor itself and other users, and kill the rest. The real sweep is never run on a developer machine; it is off by default.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| The assumption that `podPidsLimit` could not see gVisor guests | Untested reasoning | Measured: systrap stubs make guests visible (about 2 host PIDs each) |
| The sweep cannot be unit-tested for real | Killing every process of the test user would kill the developer's processes | Off by default (`SWEEP_USER_PROCESSES`); logic tested against a fake `/proc`; behaviour tested in the cluster |
| The restart check read the count too early | The pod status lags the sandbox's death by a few seconds | Poll up to 10 s for a change |
