# ADR-0021: Named workspaces on dispatcher-owned PVCs, lent to the sandbox for one session at a time

- Status: Accepted
- Date: 2026-11-27

## Context

Every session's `/workspace` was an `emptyDir`, gone with the session. Step 7 adds opt-in **named workspaces** that a later session can continue. Measured on agent-sandbox v1.0.1 ([step 7a](../steps/07a-workspaces.md)):
- A `SandboxClaim` may carry `volumeClaimTemplates` if its template allows it (`volumeClaimTemplatesPolicy: Allowed`). A template named `workspace` replaces the template's `workspace` emptyDir with a PVC named `workspace-<claim>`.
- Such a claim does not take a warm sandbox. The controller cold-starts a pod named after the claim (5 to 20 s here).
- A PVC the controller creates is owned by the sandbox: deleting the claim deletes it.
- A PVC that already exists is used only if the controller may **adopt** it: label `agents.x-k8s.io/adoptable=true` (or the controller's own tracking label). Otherwise the pod still starts and mounts it, but the claim stays `Ready=False` ("cannot adopt unowned PVC"). Adopting sets the Sandbox as the PVC's controller owner, so garbage collection deletes the PVC with the sandbox.

The step 7 experiment saw a pre-created PVC survive its claim. It did, but only because adoption had failed; the claim was never Ready, which the experiment did not check.

## Decision

- **API:** `POST /v1/sessions` takes an optional `{"workspace": "<name>"}` on the dispatcher and on the agent loop. A name is a DNS label of at most 40 characters. `GET /v1/workspaces` lists the caller's workspaces; `DELETE /v1/workspaces/{name}` deletes one with its files. `agent-cli run|chat --workspace NAME` and `agent-cli workspaces [list|delete NAME]`.
- **The dispatcher owns the volume.** On first use it creates PVC `workspace-ws-<name>` (1Gi, `standard`, labels `app.kubernetes.io/managed-by=dispatcher` and `agents.rust-agent-sandboxes/workspace=<name>`), with annotations for its owner (the control client's service account) and its last use.
- **Lent for one session:** the session's claim is `ws-<name>` with a `workspace` volume claim template. Before the claim, the dispatcher labels the PVC adoptable; the controller adopts and mounts it. When the session ends, the dispatcher first takes it back (removes the owner reference and the label), and only then deletes the claim. If it cannot take it back, it keeps the claim and logs an error. At startup it takes back every workspace before deleting orphaned claims.
- **One session at a time:** an in-memory set refuses a second session on a busy workspace with 409. The claim name is unique per workspace, so the API server would refuse it too.
- **Ownership:** a workspace belongs to the control client that created it. Others get 403 on use and do not see it listed.
- **Retention:** the reaper deletes workspaces that no session holds and that were last used (session start or end) more than `WORKSPACE_RETENTION_SECS` ago, 7 days by default. The PVC's reclaim policy is `Delete`, so the data goes with it.
- **Quota:** `persistentvolumeclaims: 4` and `requests.storage: 4Gi` in `agent-sandboxes`. The dispatcher's Role gains `persistentvolumeclaims` get, list, create, delete, patch.
- Unnamed sessions are unchanged: warm pool, `emptyDir`.

## Consequences

- A session can pick up where an earlier one left off. The model is told so in its system prompt.
- A workspace session cold-starts, so it takes seconds longer than a warm-pool session.
- **Data-loss window:** while a session runs, the PVC is owned by its sandbox. If the dispatcher is down for longer than the session's claim lifetime (2 h plus 10 min), the controller expires the claim, and garbage collection deletes the workspace. A dispatcher restart within that time is safe.
- `volumeClaimTemplatesPolicy: Allowed` lets any claim add volumes to sandbox pods. Only the dispatcher can create claims (RBAC), so this widens nothing in practice. Env-var injection stays disallowed.
- `local-path` does not enforce the 1Gi size; the quota bounds what is requested, not what is written. Disk use is bounded by the node.
- Ownership is per control client. There is one today (the agent loop), so this matters once kagent joins (step 8).

## Alternatives considered

- **Let the controller create the PVC from the claim:** it is owned by the claim's sandbox and deleted with it. No persistence.
- **A pre-created PVC without the adoptable label:** the pod mounts it, but the claim is never Ready, and the dispatcher's health check would end the session.
- **One template and warm pool (0 replicas) per workspace, with the PVC in the pod template:** no adoption, but the dispatcher would have to write pod templates, which would give it the power to define sandbox pods. Rejected.
- **Copying files out and in (tarball in a volume or object store):** more moving parts and a copy per session, for the same result.
- **Dropping the claim's shutdown time for workspace sessions,** to close the data-loss window: then a dispatcher that is gone for good leaves sandboxes running forever. Kept the backstop and documented the window.
