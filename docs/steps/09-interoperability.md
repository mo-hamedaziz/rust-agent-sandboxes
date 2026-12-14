# Step 9: Interoperability - any MCP client can use the sandboxes

- Date: 2026-12-01
- Status: Done
- Decisions: [ADR-0030](../decisions/0030-interoperability-over-kagent.md) (why this, not kagent), [ADR-0031](../decisions/0031-mcp-for-any-client.md) (design)

## Goal

Make the sandboxes usable by any MCP client, not only this project's agent loop, without new privileged components and under the same identities and rules.

## What was built

| Part | Result |
|---|---|
| 9a | Dispatcher `/v1/mcp`: `initialize` without a session creates a sandbox session whose id is the `Mcp-Session-Id`; later requests go to that sandbox, for its owner only; `DELETE` releases it; `?workspace=` puts it on a named workspace |
| 9b | Agent loop `/v1/mcp`: the front door, relaying a person's MCP traffic to the dispatcher acting for them. `agent-cli mcp`: a stdio MCP server for any client, with token, CA, session id and `DELETE` on exit. The token renewal of `agent-cli ui` moved to a shared module |
| 9c | `task mcp:verify` with stock clients: the official Python MCP SDK and the MCP Inspector CLI, both through `agent-cli mcp`, plus raw HTTP |
| 9d | This log, ADR-0031, docs, release v0.4.0 |

A client's configuration, for any MCP host that reads the usual `mcpServers` format:

```json
{ "mcpServers": { "sandbox": { "command": "agent-cli", "args": ["mcp", "--workspace", "notes"] } } }
```

## Problems found on the way

1. **The SDK hides the server's refusal one level down.** A second client on a busy workspace was refused, but the SDK wraps the error in an exception group ("unhandled errors in a TaskGroup"), so the check did not see "409". The check now unwraps grouped exceptions.
2. **A break made the suite crash instead of report.** With `agent-cli mcp` built without its `DELETE`, leaked sessions exhausted the dispatcher's limit (4). The Python script then died on the uncaught 429 before printing its sandbox list, and the shell script stopped on an unset array. Now each client section records FAIL and goes on, the sandbox list is always printed, and an empty list is handled. Under the same break, the suite now reports `FAIL release: 4 of 4 sandboxes left` and the 429 cascade.

## Verification

**Rust: 49 tests** (was 47), new:
- the fixed endpoint: two MCP clients get two sandboxes; another person gets 404; no id is 400; `GET` is 405; `DELETE` releases;
- the agent loop's front door: a person's standard MCP client runs a tool; the sandbox and workspace belong to the person at the dispatcher; another person gets 404; no token is 401; `DELETE` releases and keeps the workspace.

Removing the dispatcher's ownership check makes both fail.

**Cluster: `task mcp:verify`, 15 checks:**

```
PASS sdk: tools/list through agent-cli mcp (bash, edit, glob, grep, read, write)
PASS sdk: bash ran in a gVisor sandbox as uid 1001
PASS sdk: write then read in /workspace
PASS sdk: two clients at once get two sandboxes (sandbox-kkzlq, sandbox-dwz47)
PASS sdk: a new client does not see the first client's files
PASS sdk: a second client on busy workspace mcp-verify-30318 is refused
PASS sdk: the next client on workspace mcp-verify-3523 finds the file
PASS release: all 5 sandboxes deleted once their clients went away
PASS inspector: MCP Inspector @modelcontextprotocol/inspector@2.17.0 ran bash through agent-cli mcp (4.19.0-gvisor)
PASS http: initialize without a token (401)
PASS http: initialize as owner opens MCP session dbee30bc7ad9
PASS http: another person cannot use that session (404)
PASS http: its owner can (control) (200)
PASS http: DELETE releases it (204)
PASS http: the released session is gone (404)
```

**Shown able to fail:** `agent-cli mcp` built without its `DELETE` (locally, then restored) gives `FAIL release: 4 of 4 sandboxes left` and the session-limit cascade. After the restore, 15/15 twice.
