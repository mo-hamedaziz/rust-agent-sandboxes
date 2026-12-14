# Step 6: operations

- Date: 2026-11-27
- Status: Done

## Goal

Make the runtime hold up over time and prove its isolation continuously:

- clean up abandoned sessions;
- bound what the sandbox namespace can consume;
- automate the egress negative control;
- make network decisions visible;
- decide on in-cluster encryption.

## What was built

| Area | Change | Where |
|---|---|---|
| Lifecycle (dispatcher) | Reaper ends sessions that are idle (30 min, calls in flight count as activity), at their maximum lifetime (2 h), or whose claim is gone or not ready on 2 checks. Sessions are bound to the first pod UID seen; another UID under the same pod name ends the session. Claims get `lifecycle.shutdownTime` (lifetime + 10 min, `Delete`). | [sessions.rs](../../rust/crates/dispatcher/src/sessions.rs), [sandboxes.rs](../../rust/crates/dispatcher/src/sandboxes.rs), [auth.rs](../../rust/crates/dispatcher/src/auth.rs) |
| Lifecycle (agent loop) | Idle reaper (15 min); `closed` event with a reason; on startup, deletes dispatcher sessions left by a previous process (retried until the dispatcher answers); closes a session when a turn finds the dispatcher has ended it | [agent.rs](../../rust/crates/agent-loop/src/agent.rs), [main.rs](../../rust/crates/agent-loop/src/main.rs) |
| CLI | Shows `session closed: <reason>` | [agent-cli](../../rust/crates/agent-cli/src/main.rs) |
| Quota | `ResourceQuota` in `agent-sandboxes` (pods 8, requests 2 CPU / 2 GiB, limits 10 CPU / 5 GiB, 6 SandboxClaims) and a `LimitRange` (container defaults, max 2 CPU / 1 GiB) | [agent-sandboxes/quota.yaml](../../kubernetes/apps/agent-sandboxes/quota.yaml) |
| Egress negative control | Test pod selected by the sandbox policies, under gVisor. The check runs blocked → temporary allow-world policy → open → policy removed → blocked again. It fails closed and always cleans up. | [scripts/egress-control.sh](../../scripts/egress-control.sh), [kubernetes/verify/egress-control.yaml](../../kubernetes/verify/egress-control.yaml), `task egress:control` |
| Hubble | Relay and UI enabled in the Cilium values; `hubble` CLI 1.20.4; `task cilium:upgrade`, `task hubble:observe`, `task hubble:ui` | [cilium-values.yaml](../../kubernetes/cluster/cilium-values.yaml), [scripts/hubble.sh](../../scripts/hubble.sh) |
| Checks | `task lifecycle:verify` (5) and `task ops:verify` (10); both run at the end of `task up` | [scripts/lifecycle-verify.sh](../../scripts/lifecycle-verify.sh), [scripts/ops-verify.sh](../../scripts/ops-verify.sh) |

Decisions:
- [ADR-0018](../decisions/0018-session-lifecycle.md): session lifecycle.
- [ADR-0019](../decisions/0019-no-in-cluster-encryption-yet.md): no in-cluster encryption yet, and why.

## Findings

### A deleted sandbox pod came back with an empty workspace, and the session went on

Test: delete the pod of a sandbox that has a session.

- **What happened:** the agent-sandbox controller recreated the pod under the same name within 5 seconds. The claim stayed `Ready`, and the dispatcher kept routing the session's calls, now to a pod whose `/workspace` was empty.
- **Why it matters:** a model in the middle of a task would find its files missing and could make wrong decisions without knowing why.
- **Fix:** TokenReview already returns the pod UID. The dispatcher records the first UID that polls for a session; a different UID under the same name ends the session. In the cluster the session ended **within 4 s** of the pod deletion. The next turn tells the client: `session closed: the dispatcher ended this session's sandbox`.

### The startup cleanup raced the dispatcher's restart

The agent loop's orphan cleanup ran while the dispatcher was itself restarting, and failed with "connection refused". It is now retried in the background with backoff until it succeeds.

### Hubble shows each layer of the policy

The flows recorded for the egress control pod show three layers:
- `POLICY_DENIED` drops to `1.1.1.1:80`.
- `DROPPED` L7 DNS requests for `example.com` (Cilium's DNS proxy refuses the name).
- `POLICY_DENIED` drops to example.com's addresses on 443 after the temporary policy is removed, because the pod still had them cached from step 2.

The same destination shows `FORWARDED` flows while the temporary policy is in place, so the drops are the policy's doing and nothing else's.

## Verification

```
$ task lifecycle:verify
PASS claim session-62012c3231e9 expires in 129 min (shutdownPolicy Delete): controller-side backstop
PASS replaced pod: dispatcher ended session 62012c3231e9 within 4s and released its claim
PASS replaced pod: reason logged (reason="sandbox replaced: its pod was recreated and the workspace is gone")
PASS replaced pod: agent session closed on its next turn (the dispatcher ended this session's sandbox)
PASS restart: the new agent loop deleted 1 orphaned session(s) (session-a487dec7b9f1 released)

$ task ops:verify
PASS quota: pods 8, limits.memory 5Gi, sandboxclaims 6 (pods in use: 3)
PASS limit range: a normal pod is admitted (control)
PASS limit range: a 4 CPU / 4Gi container is refused
PASS 1. sandbox policy in force: internet blocked (name=6 ip=28)
PASS 2. temporary allow-world policy: the same probe reaches the internet (name=0 ip=0)
PASS 3. temporary policy removed: internet blocked again (name=6 ip=28)
PASS hubble: relay answered with 309 flows for the control pod
PASS hubble: policy drops to 1.1.1.1 recorded (62 flows, POLICY_DENIED)
PASS hubble: DNS queries for example.com dropped by the L7 DNS policy (46 flows)
PASS hubble: the same destination FORWARDED while the control opened egress (36 flows): drops are the policy's doing
```

**Egress negative control.** It automates a manual check and fails closed.
- Step 2 must reach the internet with the same probe. If it does not, steps 1 and 3 prove nothing, and the check says so.
- Any missing or malformed answer is a FAIL.
- The temporary policy selects only the control pod (label `rust-agent-sandboxes/egress-control`) and is removed on any exit.

**Rust tests:** 31 in all, clippy `-D warnings` clean. New in this step:
- dispatcher: idle (calls in flight protect a session), maximum lifetime, lost sandbox after two checks, pod replaced (new UID);
- agent loop: idle close with `closed` event and sandbox release, dispatcher-ended session closed on the next turn, orphans deleted at startup.

Two deliberate mutations were made and reverted; each made its test fail:
- ignore a dispatcher-ended session in the agent loop;
- never count a sandbox as lost.

**Every check after the Cilium upgrade**, 83 in all: `verify` 4, `model:probe` 6, `sandbox:verify` 14, `dispatcher:verify` 28, `agent:verify` 16, `lifecycle:verify` 5, `ops:verify` 10.

## Problems hit

| Problem | Cause | Fix |
|---|---|---|
| Session kept running against a recreated, empty sandbox | The controller recreates a deleted pod under the same name; the claim stays Ready | Bind sessions to the pod UID from TokenReview (above) |
| `jiff` 1.0 would not resolve | Its default features need a `jiff-tzdb-platform` version that is not published | `jiff` 0.2 (already in the tree through kube), without default features |
| Orphan cleanup failed at startup | It raced the dispatcher's own restart | Retry with backoff in the background |
| The first egress-control probe set had a third probe that failed even with egress open | `getent` returned an IPv6 address first, and the cluster has no IPv6 route | Two probes: by name (DNS + HTTPS) and by IP |
| The Hubble check could count flows from an earlier run | `--since 5m` | `--since` the run's own start time |

## Footprint

- Hubble relay (`hubble-relay:v1.20.1`) and UI (`hubble-ui:v0.13.5`): the Kind nodes now use about 2.3 GiB together (worker 1.0 GiB, control plane 1.3 GiB).
- The quota caps the sandbox namespace at 5 GiB of memory limits.
