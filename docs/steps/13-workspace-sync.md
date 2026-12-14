# Step 13: Workspace sync from a local folder

- Date: 2026-12-09
- Status: Done
- Decision: [ADR-0036](../decisions/0036-workspace-sync.md)

## Goal

Copy a local folder into a named workspace and a workspace back into a local folder, for the workspace's owner only, without letting either side write outside its folder: `agent-cli workspaces push DIR NAME`, `pull NAME DIR`, and `agent-cli mcp --workspace NAME --sync DIR` for MCP clients.

## What was built

| Part | Result |
|---|---|
| 13a | `sandbox-protocol`: module `archive` (feature `archive`): pack a folder into a gzip-compressed tar and unpack one, with the same rules on both sides (regular files and directories only, no path that climbs or is absolute, never through a link in the destination, modes 0644/0755, caps of 8 MiB compressed, 128 MiB of files and 10,000 entries, the whole archive checked before anything is written); internal tools `workspace_unpack` and `workspace_pack`, refused when called by name. Executor: runs them in `/workspace`. Dispatcher: `PUT` and `GET /v1/workspaces/{name}/files`, each a short session on the workspace with no network and one internal call; one transfer at a time; the sandbox hop takes 16 MiB bodies |
| 13b | Agent loop: the same two routes, passed to the dispatcher acting for the caller. `agent-protocol`: `push_workspace`, `pull_workspace`. `agent-cli workspaces push DIR NAME` and `pull NAME DIR` (`--exclude GLOB`), `agent-cli mcp --sync DIR` (with `--workspace`) |
| 13c | `task sync:verify` (21 checks, through the Gateway like any client), in `task up`; `mcp:verify` +1 (the MCP Inspector with `--sync`) |
| 13d | Docs: ADR-0036, "Copy files in and out" in the getting-started guide, architecture, security, versions, this log, release v0.8.0 |

What `task sync:verify` proves:

1. **Push:** a folder (nested directories, a name with a space, an executable script, a link, a `node_modules` left out with `--exclude`) goes into a new workspace. A session on it sees exactly those files, with their modes, owned by the sandbox user, and runs them. The internal pack and unpack tools are not offered over MCP, and calling one is refused.
2. **Pull:** what the session wrote comes back; a link it made and `--exclude venv` are left out; the pushed files come back identical. A link already in the destination folder is not written through.
3. **Refusals, each next to an accepted request:**
   - another person cannot pull (404) or push (403); the owner can;
   - a busy workspace is refused (409);
   - an archive with a path that climbs out is refused (400), and its valid entries are not written either;
   - links in a crafted archive are skipped, while its file is written;
   - a gzip bomb (200 KiB claiming 200 MiB) is refused (400);
   - an archive over 8 MiB is refused (413), while a 7.5 MiB one goes in and comes back out identical;
   - a workspace over the cap is refused when pulled (422), and one that does not exist is not found (404).

## Problems found on the way

1. **Two checks that would have passed or failed for the wrong reason.** The expected directory count included an excluded directory, and the "nothing written" check matched any name containing "link", including the file the crafted archive was allowed to write. Both now name exact entries.
2. **Memory on the way.** An archive is held several times over (raw, base64, JSON) on its way through the agent loop (128 MiB), the dispatcher (128 MiB) and the relay (64 MiB). The cap is 8 MiB compressed, the dispatcher runs one transfer at a time, and the agent loop hands the body on without copying it. A check pushes and pulls a 7.5 MiB archive of random bytes.

## Verification

**Rust: 86 tests** (was 77): the archive rules (a round trip without links or excluded paths; climbing and absolute paths refused with nothing written; links in an archive skipped; no writing through a link in the destination; the caps, including a gzip bomb; the compressed cap when packing), the internal tools refused by name, a push and pull through the dispatcher and the real relay and executor (with someone else's pull and push, an unknown workspace, an archive over the cap, a climbing path), and a push through the agent loop. Shown able to fail: unpacking that accepts `..`, a pull without the ownership check, and an agent loop pushing as itself instead of for the caller each fail their tests.

**Shown able to fail (cluster):** a sandbox image whose unpacking accepts `..` was built and deployed. `task sync:verify` then failed 2 of its 21 checks, and passed the other 19:

```
FAIL archive: climb: 400 {"error":"../escape.txt: Permission denied (os error 13)"}
FAIL archive: workspace after the refusals: before-climb.txt links-ok.txt
```

The sandbox tried to write `/escape.txt`, which only the read-only root filesystem stopped, and the archive's valid entry was written. The image pin was then restored.

**Model-free:** `task up MODEL=none` stopped at the first run of `sync:verify` (the two check bugs above); after the fixes, `task sync:verify` passed 21 of 21 on that cluster.

**Full mode, the release gate: `task down && task up` from scratch: 253 checks, 253 passed, 0 failed, 0 skipped** (231 before, plus 21 in `sync:verify` and 1 in `mcp:verify`).
