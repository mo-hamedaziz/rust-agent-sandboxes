# Step 7a: persistent, resumable workspaces

- Date: 2026-11-27
- Status: Done
- Decision: [ADR-0021](../decisions/0021-named-workspaces-on-lent-pvcs.md)

Roadmap step 7 has three parts: workspaces (this log), scheduled runs ([07b](07b-scheduled-runs.md)) and encryption between sandbox and dispatcher ([07c](07c-encryption.md)).

## Goal

Opt-in named workspaces that outlive a session, one session at a time, with retention and quota, and `agent-cli workspaces`.

## Experiments

### First experiment (previous session)

In a scratch namespace, with `volumeClaimTemplatesPolicy: Allowed` and a 1-replica warm pool:
1. A claim with `volumeClaimTemplates` does not adopt the warm pod. It cold-starts a pod named after the claim, in about 20 s, and the controller creates PVC `workspace-<claim>`, which replaces the `workspace` emptyDir.
2. That PVC is owned by the claim's sandbox: deleting the claim deletes it.
3. A pre-created PVC `workspace-<claim>` was mounted, kept when the claim was deleted, and mounted again by the next claim. A file written in the first was read in the second.

### Second experiment (this session): the claim was never Ready

The first implementation followed result 3. In the cluster, every workspace session failed with 503 after the 60 s bind timeout, although the pod started within 4 s. The claim's status said why:

```
Ready=False ReconcilerError: cannot adopt unowned PVC "workspace-ws-dbg": missing required pool
authorization label ("agents.x-k8s.io/adoptable") or sandbox tracking label ("agents.x-k8s.io/sandbox-name-hash")
```

The controller source (`controllers/sandbox_controller.go`, `reconcilePVCs`, v1.0.1) shows the rule. An existing PVC that nobody owns is adopted only if it carries one of those labels, and adopting means `SetControllerReference(sandbox, pvc)`. In experiment 3 the PVC survived only because adoption failed, and the claim was never Ready, which that experiment did not check. With the label, the PVC would be owned by the sandbox and deleted with it.

## Design

The dispatcher lends the PVC for one session and takes it back. Full rationale in ADR-0021.

| When | Dispatcher action | PVC state |
|---|---|---|
| First use | create `workspace-ws-<name>`, labels `managed-by`, `workspace`, `adoptable=true`; annotations owner, last-used | unowned, adoptable |
| Session start | label `adoptable=true`, last-used = now; create claim `ws-<name>` with a `workspace` volume claim template | adopted: owner = Sandbox `ws-<name>` |
| Session end | **first** remove `ownerReferences` and the `adoptable` label; then delete the claim; last-used = now | unowned, kept |
| Dispatcher start | take back every workspace, then delete orphaned claims | unowned |
| Retention | delete if free and last used more than 7 days ago | deleted (reclaim policy `Delete`) |

Other details:
- A busy workspace is refused with 409, in memory before any API call. A previous claim that is still terminating is waited for (create retried on 409 until the bind deadline).
- The agent loop passes refusals on with their status (400, 403, 404, 409) instead of 502, and adds a line to the system prompt: `/workspace` is persistent, and earlier files may be there.
- `CreatedSession`, `SessionCreated`, `SessionSummary` and the `session` event gain an optional `workspace` field. It is absent for unnamed sessions, so the wire format of existing clients is unchanged.

## Changes

- `rust/crates/dispatcher`: `sandboxes.rs` (claims by name, workspace PVCs, lend and take back), `sessions.rs` (busy set, ownership, retention pass), `api.rs` (body on create, `/v1/workspaces`), `client.rs` (`ApiError` with status, workspace calls), `main.rs` (`WORKSPACE_RETENTION_SECS`).
- `rust/crates/agent-protocol`, `agent-loop`, `agent-cli`: `--workspace`, `workspaces [list|delete]`, pass-through.
- `kubernetes/apps/agent-sandboxes`: template `volumeClaimTemplatesPolicy: Allowed`; dispatcher Role on PVCs; `WORKSPACE_RETENTION_SECS=604800`; quota `persistentvolumeclaims: 4`, `requests.storage: 4Gi`.
- `scripts/workspace-verify.sh`, `task workspace:verify` (in `task up`); `ops:verify` checks the new quota lines.

## Verification

**Rust:** 38 tests, 7 of them new:
- busy refusal, reuse after the session, unnamed sessions untouched;
- ownership and name validation;
- retention: old deleted; recent and busy kept;
- the agent loop's pass-through of 409/400/404 and the system-prompt line;
- name rules.

Breaking the busy check and the retention age check makes the dispatcher tests and the agent-loop test fail.

**Cluster: `task workspace:verify`, 28 checks, no model.** Tool calls go straight to the session's MCP endpoint with curl (protocol `2025-06-18`), with an `agent-loop` token through a port-forward.

```
PASS persistence: session on new workspace verify-26665 created in 5s (201)
PASS persistence: its sandbox is a cold-started pod named after the claim, not a warm one (ws-verify-26665)
PASS persistence: the executor (uid 1001) wrote note.txt on the volume (0 777 1001 644)
PASS persistence: during the session the PVC is lent to the sandbox (adopted: owner reference, adoptable label) (Sandbox/ws-verify-26665 true)
PASS busy: a second session on verify-26665 is refused (409)
PASS busy: deleting verify-26665 while in use is refused (409)
PASS busy: a session on another workspace (verify-ctl-14715) is accepted (control) (201)
PASS persistence: PVC kept after the session, taken back (no owner reference, no adoptable label) (Bound <>)
PASS persistence: session f2af3e27d5c1 read note.txt written by session c2a0cf298318 (kept-284796197)
PASS ephemeral: it got a warm-pool sandbox (sandbox-twqtz)
PASS ephemeral: note.txt is not in an unnamed session's workspace
PASS retention: verify-old-20867, unused for 8 days (> 7), deleted with its PVC within 27s
PASS retention: verify-ctl-14715, used minutes ago, kept (control) (Bound)
PASS retention: verify-26665, 8 days old but in use, kept (Bound)
...
```

**Shown able to fail:**
- First run: the port-forward was not up yet, and some checks passed on empty values. They now require the object they talk about to exist, and the script stops if the dispatcher is unreachable.
- `WORKSPACE_RETENTION_SECS=999999999` (Flux suspended): `FAIL retention: verify-old-7956 still there after 60s`.
- `volumeClaimTemplatesPolicy: Disallowed`: `FAIL persistence: session on new workspace ... want 201, got 503`, and the checks that follow fail too.
- Restored through Flux, then 28/28 twice.

**With the model:** `agent-cli run -w demo` wrote `notes.txt`. A second `run -w demo` (a new session and a new pod) read "first run" back. `agent-cli workspaces` listed `demo  free  last used 0s ago`, and `workspaces delete demo` removed it.
