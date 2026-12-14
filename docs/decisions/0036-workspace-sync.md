# ADR-0036: Workspace sync from a local folder

- Status: Accepted
- Date: 2026-12-09
- Implements: step 13
- Builds on: [ADR-0021](0021-named-workspaces-on-lent-pvcs.md) (named workspaces), [ADR-0024](0024-agent-loop-authentication-and-delegation.md) (people own their workspaces)

## Context

Named workspaces keep files between sessions, but the only way to put files in was to have the agent write them, one tool call at a time, and the only way to get results out was to read them back the same way. Working on a local project, or handing an MCP client a folder to start from, needs a copy in both directions: a local folder into a workspace, and a workspace into a local folder.

The copy crosses the trust line twice. The folder comes from the person, but what comes back was written inside the sandbox, where the model and every command it ran could put anything. Neither side may be made to write outside its folder.

## Decision

**A gzip-compressed tar, carried through the agent loop and the dispatcher, unpacked or packed inside a short session on the workspace.**

- **API:** `PUT /v1/workspaces/{name}/files` with the archive unpacks it into the workspace (created if needed); `GET /v1/workspaces/{name}/files?exclude=GLOB` returns the workspace as an archive, with a summary header. The agent loop passes both to the dispatcher acting for the caller; the dispatcher's existing ownership rules apply: another person's workspace is 404 for a pull, 403 for a push, and a workspace a session holds is 409.
- **In the sandbox:** the dispatcher starts a session on the workspace, with no network (`none`), sends one internal tool call (`workspace_unpack` or `workspace_pack`, the archive base64-encoded in the JSON), and ends the session. The internal tools are not offered to models or MCP clients, and calling one by name is refused.
- **One set of rules, shared by the sandbox and `agent-cli`** (module `archive` in `sandbox-protocol`):
  - only regular files and directories travel; symbolic links, hard links and special files are skipped and named in the summary;
  - entry paths are relative and may not climb (`..`); unpacking never writes through a link already in the destination (a file entry replaces a link to a file; a path through a linked directory is skipped);
  - modes become 0644, or 0755 for executables and directories; owners are not kept (files belong to the sandbox user inside, to the person outside); modification times are kept;
  - caps: 8 MiB compressed, 128 MiB of files, 10,000 entries. The archive is read in full before anything is written, so one that breaks a rule writes nothing.
- **Merge, not mirror:** files in the archive overwrite their namesakes; other files are kept. Deleting is left to sessions or to deleting the workspace.
- **Memory:** an archive is held a few times over (base64, JSON) on its way. The dispatcher runs one transfer at a time; the 8 MiB cap keeps the relay (64 MiB) and the dispatcher and agent loop (128 MiB) within their limits, which a check proves with a 7.5 MiB archive.
- **Clients:** `agent-cli workspaces push DIR NAME`, `agent-cli workspaces pull NAME DIR` (both with `--exclude GLOB`), and `agent-cli mcp --workspace NAME --sync DIR`, which pushes the folder before the MCP client starts.

## Consequences

- A local project can be handed to the agent or to any MCP client in one command, and the results brought back in another.
- What comes back from a sandbox cannot place files outside the chosen folder, nor plant links in it.
- Each transfer starts a sandbox on the workspace: a few seconds, and it uses one of the session slots while it runs.
- 8 MiB compressed fits source trees and documents, not dependencies or build outputs: `--exclude` leaves them out (`node_modules`, `target`, `venv`).
- Links are lost both ways: a project that relies on them gets copies of nothing. Recreating them is a command in the session.
- There is no deletion and no sync of changes: a push of a folder after files were removed locally leaves them in the workspace.

## Alternatives considered

- **Write files through the `write` tool, one call each:** text only, no modes, one round trip per file, and every file would pass through the model's tool path. Rejected.
- **Chunked streaming without a cap per request:** would lift the 8 MiB limit, at the cost of a resumable protocol across three hops. Deferred: the cap covers the intended use, and the relay's 64 MiB limit is the tight spot.
- **`kubectl cp` into the workspace's volume:** needs Kubernetes rights on `agent-sandboxes` that people do not have (ADR-0024), bypasses ownership, and follows links on extraction. Rejected.
- **rsync over a port-forward:** a second way into the sandbox, outside the dispatcher and its rules. Rejected.
- **Carry links whose target stays inside the folder:** safe only with a check of every link against every later entry; skipping them all is simpler and leaves nothing to get wrong.
