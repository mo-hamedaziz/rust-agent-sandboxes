# ADR-0022: Scheduled runs: a CronJob running agent-cli against the agent loop, admitted by label

- Status: Accepted
- Date: 2026-11-27

## Context

Step 7 adds scheduled runs: a prompt sent to the agent on a schedule, typically against a named workspace ([ADR-0021](0021-named-workspaces-on-lent-pvcs.md)), so that each run continues from the last. The agent loop has no authentication of its own. Until now its only entrance was `kubectl port-forward` ([ADR-0017](0017-agent-loop-design.md)), and the agent-control policy admitted no in-cluster ingress.

## Decision

- **A Kubernetes CronJob in `agent-control`, running the existing client.** The `agent-cli` binary gets its own image (`scratch` + static binary, Dockerfile target `agent-cli`, digest pinned like the others). The job runs `agent-cli --url http://agent-loop.agent-control.svc.cluster.local:8080 run --workspace <name> "<prompt>"`. Its exit code is the run's outcome.
- **Admitted by label:**
  - pods labelled `app.kubernetes.io/name: scheduled-run` may reach the agent loop's port 8080, and nothing else (`scheduled-runs` policy: no Ollama, no dispatcher, no internet);
  - the agent loop admits only them in-cluster (`agent-loop-ingress`);
  - the namespace-wide `agent-control-egress` no longer selects them, so they do not inherit its Ollama and dispatcher rules.
- **Own identity:** service account `scheduled-run`, no token mounted, no role binding.
- **Run policy:**
  - `concurrencyPolicy: Forbid`;
  - `backoffLimit: 0`: a failed run is reported, and the next schedule is the retry;
  - `activeDeadlineSeconds: 900`, `startingDeadlineSeconds: 600`;
  - `ttlSecondsAfterFinished: 86400`, and 3 finished jobs of each kind kept.

  A run whose workspace is busy fails with the dispatcher's 409.
- **The example ships suspended:** `workspace-journal` (daily at 06:00 UTC) appends a timestamp to `journal.log` in workspace `journal`. The model runs on the host, which may be asleep or busy, so schedules are opt-in: unsuspend it, or copy it.

## Consequences

- Scheduling, history, missed-run and concurrency handling come from Kubernetes, with no new component.
- Anyone who can create a pod in `agent-control` can label it `scheduled-run` and use the agent loop. Creating pods there already gives more than that (the agent loop's own service account, the dispatcher's control API), so the trust boundary stays the namespace. Real authentication of the agent loop's API would be needed once it is exposed further.
- Each run is a new session, so the model sees only the workspace's files, not earlier transcripts. Continuity lives in files, which the prompt should say.
- Schedules are manifests, changed through Git and Flux like everything else. There is no API to create them.

## Alternatives considered

- **A scheduler inside the agent loop** (an API to register prompts and cron expressions): it needs persistent state, which the loop does not have, and duplicates CronJob.
- **A CronJob calling the dispatcher directly:** that skips the model; a scheduled run is meant to be an agent turn.
- **A token for scheduled runs, checked by the agent loop:** the right step once the agent loop has authentication (none today). Network identity matches the current model of the namespace as the boundary.
- **`kubectl port-forward` from a host cron:** it depends on the host's crontab and on kubeconfig credentials, and it is invisible to the cluster.
