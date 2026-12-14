# ADR-0035: Egress profiles, chosen per session

- Status: Accepted
- Date: 2026-12-09
- Implements: step 12
- Builds on: [ADR-0034](0034-egress-proxy.md) (its `ALLOW_HOSTS`, one list for every session, is replaced)

## Context

Step 11 made the egress proxy the sandboxes' only way out, with one allow-list for every session, kept empty. Real work needs some sessions to install packages or clone a repository, while most should keep no network. The choice belongs to whoever starts the session, and it must hold for that session only.

## Decision

**Named profiles in a ConfigMap; a session picks one by name when it is created.**

- **Profiles:** ConfigMap `egress-profiles` in `agent-sandboxes`, one JSON file. Each profile has a description, host names (exact, or `*.domain`; no addresses, no ports) and a byte cap per session. Shipped:
  - `none`: no hosts. It always exists and is the default, so a session that names nothing has no network, as before.
  - `packages`: PyPI, npm, crates.io and Go modules (`pypi.org`, `files.pythonhosted.org`, `registry.npmjs.org`, `crates.io`, `index.crates.io`, `static.crates.io`, `proxy.golang.org`, `sum.golang.org`); 1 GiB.
  - `git`: `github.com`, `gitlab.com` (git over https); 512 MiB.
- **The dispatcher owns them.** It mounts the ConfigMap and reads the file on every use:
  - at session creation, it refuses an unknown name (400) before claiming a sandbox, and stores the name with the session;
  - its pod lookup for the egress proxy (ADR-0034) now returns the profile's name, hosts and byte cap with the session;
  - `GET /v1/egress/profiles` lists them for control clients.
- **The proxy decides per connection** from what the lookup returns, as before; it has no list of its own any more. The audit line gains `egress=<profile>`.
- **Chosen everywhere a session is created:**
  - `agent-cli run|chat|mcp --egress PROFILE`, and `agent-cli egress-profiles` to list them;
  - `egress` in `POST /v1/sessions` (agent loop and dispatcher);
  - `?egress=` or the `x-sandbox-egress` header on the MCP `initialize`;
  - a "Network" select in the web UI's form.
- **The agent loop keeps the profile:** it is stored with the session (a new column; older sessions read back as `none`), shown in the session list and events, and kept when a closed session continues on a new sandbox. The model's instructions name the profile and its hosts, or say there is no network.
- **The sandbox image gains the tools:** `git`, `python3` with `pip` (in a venv: the root filesystem is read-only, and `HOME` is `/workspace`), `nodejs` and `npm`. They read the proxy settings every command already has.
- **Anyone may pick any profile.** Limiting profiles by person or group is a later improvement.

## Consequences

- A session can install packages or clone repositories from the profile's hosts, and nothing else. Sessions that name no profile are unchanged.
- **A change to the ConfigMap applies to running sessions** once the kubelet updates the mounted file (about a minute): the hosts are looked up per connection. A profile removed from the file allows nothing; an unreadable file leaves only `none`.
- **Known risk, unchanged from ADR-0034, now in use:** an allowed host that accepts uploads (a package index, a git server) can receive what a session sends. The profile's cap limits how much, and the audit says where. Read-only mirrors would remove the risk.
- The sandbox image is larger (python3, nodejs, git), and pulling it the first time takes longer.
- Profiles are only as narrow as their hosts: `github.com` serves every public repository, and its owners' content.

## Alternatives considered

- **Hosts chosen freely per session** (a list in the request): no review of what a session may reach, and every client would have to know the right hosts for pip or npm.
- **Profiles in the proxy** (its own ConfigMap): the dispatcher could not refuse an unknown name when the session is created, and a typo would give a session that silently reaches nothing.
- **Profiles fixed at session creation** (hosts copied into the session): simpler to reason about, but removing a host would not affect sessions already running.
