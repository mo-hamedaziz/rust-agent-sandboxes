# ADR-0024: Authenticate the agent loop's callers with service-account tokens; owners are people, down to the dispatcher

- Status: Accepted
- Date: 2026-11-29

## Context

The agent loop had no authentication of its own. Its entrances were `kubectl port-forward` and, since step 7b, pods labelled `scheduled-run`. Anyone who could create a pod in `agent-control` could use it, and every caller saw every session. The article this project compares with uses API keys. Step 8 closes the gap before kagent (step 9).

## Decision

- **Tokens:**
  - Every API and UI request carries a bearer token for the audience `agent-loop`.
  - The agent loop checks it with TokenReview, the same code as the dispatcher's (`dispatcher::auth`, now with a configurable audience).
  - `/healthz` stays open for the kubelet.
- **Who:** an allow-list (`AGENT_CLIENTS`) of exact service accounts or whole namespaces (`system:serviceaccount:<ns>:*`).
  - People are service accounts in the new namespace `agent-users`, one per person (`owner` by default).
  - Scheduled runs use `agent-control:scheduled-run`.
- **Getting a token:**
  - `agent-cli` runs `kubectl create token <person> -n agent-users --audience agent-loop --duration 1h`, so Kubernetes RBAC on `serviceaccounts/token` decides who may act as whom. Nothing is stored.
  - Scheduled runs mount a projected token (10 minutes, rotated by the kubelet).
- **Ownership:** sessions and workspaces belong to the caller. Someone else's session is reported as missing (404).
- **Delegation to the dispatcher:**
  - The agent loop names the person in an `x-on-behalf-of` header. The dispatcher accepts that header only from clients listed in `DELEGATING_CLIENTS` (the agent loop) and refuses it from anyone else (403).
  - The dispatcher records the person as the owner of the sandbox session and of the workspace.
  - A delegating client acting as itself still reaches every session it created, for its startup cleanup.
- **The agent loop's new rights:** an API token mounted for TokenReview (`system:auth-delegator`), and egress to the API server (port 6443) only.

## Consequences

- No static secret exists anywhere for the agent loop: tokens live at most an hour (people) or 10 minutes (pods).
- A label alone no longer gets in: a pod labelled `scheduled-run` without a token gets 401. The network rule stays as a second layer.
- Every service account in `agent-users` is a person, including its automatic `default` account. Tokens for it still need RBAC to create.
- People in this design have Kubernetes credentials. A sign-in for people without them (OIDC) remains a later improvement ("reach beyond the host").

## Alternatives considered

- **API keys** stored hashed in a Secret, as the article uses: long-lived secrets to issue, rotate and revoke, against tokens that Kubernetes already issues and expires.
- **OIDC sign-in (Dex):** heavier, and it only pays off for browsers off the host.
- **Ownership only in the agent loop, with workspaces owned by `agent-loop` at the dispatcher:** then any person reaching the agent loop could use any workspace. Delegation keeps the dispatcher's own check meaningful.
