# ADR-0018: Session lifecycle: three layers of cleanup, and a session bound to one pod

- Status: Accepted
- Date: 2026-11-27

## Context

Each session holds a gVisor sandbox. Up to step 5, a sandbox was released only when the client deleted its session. A client that disappeared left its sandbox claimed, until the dispatcher restarted, and at most `MAX_SESSIONS` (4) can exist. Restarting the agent loop also orphaned its dispatcher sessions.

Step 6 also found that deleting a sandbox pod does not end the session. The sandbox controller recreates the pod **under the same name** within seconds. The claim stays `Ready`, and the session silently continues in a new pod with an empty `/workspace`.

## Decision

Three layers, each a backstop for the one before it:

| Layer | Ends a session when | Defaults |
|---|---|---|
| Agent loop | No turn has run for `IDLE_TIMEOUT_SECS`. On startup it deletes every dispatcher session its account owns, because those belong to a previous process. Each ending emits a `closed` event. | 15 min, checked every 30 s |
| Dispatcher | No tool call for `IDLE_TIMEOUT_SECS` and none in flight; `MAX_LIFETIME_SECS` reached, busy or not; the claim is gone or not ready on 2 consecutive checks; or the session's pod presents a **different pod UID** than the first one seen (pod replaced) | 30 min, 2 h, checked every `REAP_INTERVAL_SECS` (30 s) |
| Agent-sandbox controller | The claim's `spec.lifecycle.shutdownTime` passes (`shutdownPolicy: Delete`), set at creation to max lifetime + 10 min. Works even if both services are gone. | 2 h 10 min |

**Pod binding.** TokenReview already returns the pod's name and UID (`authentication.kubernetes.io/pod-uid`).
- The first poll records the UID.
- A poll or result from the same pod name with another UID ends the session ("sandbox replaced: its pod was recreated and the workspace is gone"). No call is delivered to the new pod.

**Propagation.** When a turn finds its dispatcher session gone, the agent loop closes its own session with that reason, so the client learns why.

## Consequences

- An abandoned session costs a sandbox for at most 15 minutes when the agent loop is healthy, 30 minutes if only the dispatcher is running, and 2 h 10 min with nothing running.
- Each `closed` event says why the session ended.
- Long tasks are cut at 2 hours. `MAX_LIFETIME_SECS` is the knob.
- A sandbox can never silently lose its workspace mid-session. The model is told the session ended, instead of finding its files missing.
- The idle and lifetime timeouts are tested in Rust with short durations. In the cluster, `task lifecycle:verify` tests the claim expiry, the replaced pod and the orphan cleanup.

## Alternatives considered

- **Client keep-alives (heartbeats):** each client must implement them. Activity is already visible to the servers.
- **Relying only on `shutdownTime`:** a fixed lifetime cannot tell a busy session from an idle one, and acts only after 2 hours.
- **Watching pods from the dispatcher:** it would need pod `watch` RBAC. The UID from TokenReview detects a replacement without any extra permission.
- **Persisting sessions (database or CRD) so restarts do not lose them:** a much bigger change; out of scope for the proof of concept.
