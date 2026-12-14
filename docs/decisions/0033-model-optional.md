# ADR-0033: The model is optional: `MODEL=none` runs the platform for MCP clients only

- Status: Accepted
- Date: 2026-12-06
- Implements: step 10

## Context

Since step 9 any MCP client can drive the sandboxes ([ADR-0031](0031-mcp-for-any-client.md)), bringing its own model. The local model (`qwen3.5:9b` on Ollama) is then needed only by the project's own agent loop, but `task up` still required it: a 7.6 GB download, about 8 GB of memory while loaded, and checks that fail without it. Most people who want sandboxed execution already have an agent they prefer.

## Decision

- **One setting, `MODEL`, with `none` meaning no model.** `task up MODEL=none` installs and checks everything except what needs a model turn. The default stays `qwen3.5:9b`, and the release gate stays the full mode.
- **The setting reaches the cluster through Flux.** `task flux:bootstrap` writes ConfigMap `flux-system/cluster-settings` (`MODEL=…`) before applying the Flux objects; the apps Kustomization substitutes it into the manifests (`postBuild.substituteFrom`). The ConfigMap is required: when an optional source is missing, Flux skips substitution and would deploy the literal `${MODEL:=…}`, so a missing setting stops the reconcile with an error instead and keeps what is running. Switching modes on a running cluster is `task flux:bootstrap MODEL=…`.
- **The agent loop keeps running without a model.** It stays the authenticated front door for MCP clients, the web UI and the session and workspace lists. With `MODEL=none` it has no model client at all:
  - creating a session or sending a message returns `503` "no model configured" at once, before any sandbox is claimed;
  - the refusal comes before the session lookup, so it says nothing about whether a session exists;
  - the web UI shows a notice in place of its prompt forms;
  - scheduled runs fail the same way, so they are not checked in this mode.
- **Checks say what they leave out.** The check scripts read `MODEL`. Each check that needs a model turn prints a `SKIP … (N checks): needs a model` line instead of running. `task up` collects every group's output in `.checks.log` and ends with `scripts/check-summary.sh`: checks in all, passed, failed, skipped, and the skipped groups with their reasons.
- **New checks for the mode,** each shown able to fail:
  - a new session gets 503 "no model configured" within 2 s;
  - a message gets 503, whether or not the session exists;
  - the refused session claims no sandbox;
  - the UI shows the notice and no prompt form;
  - the agent loop really runs with the requested `MODEL`, in both modes, so a substitution that did not happen is caught.

## Consequences

- The sandboxes can be used from any MCP client without Ollama. The cluster's own needs (the 12 GiB VM) do not change.
- Some properties are only checked in the full mode: isolation and ownership of agent-loop sessions, the lifecycle checks and scheduled runs. Isolation and ownership of MCP sessions are checked in both modes (`mcp:verify`).
- Flux substitution applies to every manifest under `kubernetes/apps`: a literal `${…}` there would now be replaced, and needs escaping (`$${…}`).
- Ollama's Service and the agent loop's egress rule to it stay in place without a model. They are unused and harmless, and they keep the two modes' manifests identical apart from one value.

## Alternatives considered

- **A second set of manifests (a Kustomize overlay) for the model-free mode:** two artifacts to publish and keep in step, for one value.
- **Leaving the agent loop out without a model:** MCP clients would then need a different front door, and the UI and the lists would go too.
- **Skipping whole check scripts:** simpler, but it would also drop the security checks that do not need a model (ingress, egress, authentication, TLS).
