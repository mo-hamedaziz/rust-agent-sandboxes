# Step 7b: scheduled runs

- Date: 2026-11-27
- Status: Done
- Decision: [ADR-0022](../decisions/0022-scheduled-runs.md)
- Builds on: [07a, named workspaces](07a-workspaces.md)

## Goal

A CronJob that sends a prompt to the agent loop, against a named workspace, so that runs build on each other.

## Changes

- `rust/Dockerfile`: builds `agent-cli` in the shared build stage, plus a new target `agent-cli` (`scratch`, 3.3 MB). `task image:agent-cli`; digest pinned in `kubernetes/apps/kustomization.yaml`.
- `kubernetes/apps/agent-control/scheduled-runs.yaml`:
  - service account `scheduled-run` (no token);
  - CronJob `workspace-journal`: suspended, daily 06:00 UTC, `Forbid`, `backoffLimit: 0`, deadline 900 s. The prompt appends a UTC timestamp to `journal.log` and counts the lines.
- `kubernetes/apps/agent-control/network-policy.yaml`:
  - `agent-control-egress` now excludes scheduled-run pods;
  - new `scheduled-runs` (egress to agent-loop:8080 and DNS only);
  - new `agent-loop-ingress` (8080 from scheduled-run pods only).
- `scripts/schedule-verify.sh`, `task schedule:verify` (in `task up`).

No Rust code changed: `agent-cli run --workspace` from step 7a is the whole client.

## Verification

`task schedule:verify`, 16 checks. Runs are Jobs made from the CronJob's own template with `kubectl create job --from=cronjob/...`. Only the workspace name is changed, to a throwaway one, so the check never touches the user's `journal` workspace. The journal is read back through the dispatcher's MCP endpoint, not through the model.

```
PASS cronjob: workspace-journal is suspended, one run at a time, service account scheduled-run without a token (true Forbid scheduled-run false)
PASS cronjob: no role binding grants scheduled-run anything ()
PASS busy: session a5c932df668e holds workspace sched-verify-30557
PASS busy: the run failed with the dispatcher's refusal (HTTP 409 Conflict: {"error":"workspace sched-verify-30557 is in use by another session"})
PASS run 1: Job from the CronJob's template finished in 15s (Complete)
PASS run 1: session on workspace sched-verify-13929 ran the command ($ date -u +%Y-%m-%dT%H:%M:%SZ >> journal.log && wc -l < jour...)
PASS run 2: Job from the CronJob's template finished in 6s (Complete)
PASS runs: journal.log in workspace sched-verify-13929 has one line per run, read back through the dispatcher (2)
PASS network: a scheduled-run pod reaches the agent loop (200)
PASS network: another pod in agent-control does not (000)
PASS network: a scheduled-run pod cannot reach Ollama (000)
PASS network: a scheduled-run pod cannot reach the dispatcher (000)
PASS network: a scheduled-run pod cannot reach the internet (000)
PASS network: the other pod still reaches Ollama (control for the selector change) (200)
```

**Shown able to fail** (Flux suspended for each break, then restored through Flux):
- **`agent-loop-ingress` deleted:**
  - the runs fail ("connect to the agent loop");
  - `journal.log` is missing;
  - `FAIL network: a scheduled-run pod reaches the agent loop: want 200, got 000`.
- **`agent-loop-ingress` opened to every pod in agent-control:** the "another pod does not" check still **passed**. The other pod is also blocked by its own egress (`agent-control-egress` has no rule to the agent loop), so this boundary has two layers.
- **Opened on both sides** (ingress from all, plus an egress rule in `agent-control-egress`): `FAIL network: another pod in agent-control does not: want 000, got 200`.
- **After the restore:** 16/16 twice.

## Notes

- With the model warm, a run takes 6 to 15 s: a cold-started workspace sandbox, one model call and one tool call.
- The first run of the script reported the busy refusal without its text: the grep pattern did not match the JSON error. The check now requires "HTTP 409 ... in use" in the job's output.
