# ADR-0027: Durable sessions in SQLite on the agent loop's own volume

- Status: Accepted
- Date: 2026-11-29

## Context

Sessions lived in the agent loop's memory: a restart, a redeploy or an idle timeout lost the conversation, and nothing could show past sessions. The article's platform keeps a session log. A UI on par with it needs history.

## Decision

- **Store:**
  - SQLite (rusqlite with its bundled SQLite) on a 1Gi PVC, `agent-loop-sessions`, at `SESSIONS_DB`.
  - It holds the session (owner, workspace, model), its events and its model transcript.
  - Writes go in order to one writer thread, so the async code never blocks on disk.
- **Lifecycle:**
  - A session has its own id and outlives its sandbox.
  - It is *closed* when its sandbox is released (idle timeout, the dispatcher ended it, or an agent-loop restart).
  - A closed session stays listed with its history, and a new message continues it on a new sandbox, on the same named workspace if it has one.
  - The `session` event repeats with each new sandbox and names the dispatcher session behind it.
  - Delete removes it for good. Sessions unused for `SESSION_RETENTION_SECS` (30 days) are deleted.
- **History for the model:** the system prompt plus as many recent messages as fit in `HISTORY_BUDGET_CHARS` (40,000), cut at a user message, with a note of how many were left out.
- **Events:** each event gains a timestamp (`at_ms`).
- **Summaries:** session summaries gain `active`, `title` (the first message), `created_unix` and `updated_unix`.
- **CLI:** `agent-cli run --session ID` continues a session.

## Consequences

- An agent-loop restart no longer loses conversations. Only the turn running at that moment is lost, with its sandbox.
- The agent loop is one replica with a single-writer volume (`Recreate`), which it already was.
- The dispatcher's own state stays in memory. Sandboxes are disposable; named workspaces carry the files.

## Alternatives considered

- **One JSON file per session:** no transactions, rewritten on every event.
- **A database server (PostgreSQL):** another component to run for one writer.
- **Storing history with the named workspace:** it would cover only named sessions, and mix the agent's files with its own records.
