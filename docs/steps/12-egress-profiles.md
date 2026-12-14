# Step 12: Egress profiles in use

- Date: 2026-12-09
- Status: Done
- Decision: [ADR-0035](../decisions/0035-egress-profiles.md)

## Goal

Let a session be given network on purpose: named egress profiles (`none`, `packages`, `git`) in a ConfigMap, chosen when the session is created, enforced by step 11's egress proxy. Put the tools that use them in the sandbox image, and prove them with a real `pip install`, `npm install` and `git clone`, from the agent loop's clients and from a stock MCP client. Sessions that name no profile keep no network.

## What was built

| Part | Result |
|---|---|
| 12a | Dispatcher: module `profiles` (a JSON file, re-read on every use; `none` always there, with no hosts; names and hosts checked). A session stores its profile's name; `POST /v1/sessions` and the MCP `initialize` (`?egress=`, `x-sandbox-egress`) take one and refuse an unknown name (400) before claiming a sandbox; `GET /v1/egress/profiles` lists them; the egress proxy's pod lookup returns the profile with its hosts and byte cap. Egress proxy: no `ALLOW_HOSTS` or `SESSION_BYTE_CAP` any more; hosts and cap come with each lookup; the audit line gains `egress=` |
| 12b | Agent loop: `egress` on session creation, stored with the session (new column, migrated: older sessions are `none`), kept when a closed session continues, in the session list and the `session` event; `GET /v1/egress-profiles`; the model's instructions name the profile and its hosts, or say there is no network; MCP passes `x-sandbox-egress` through. `agent-cli run|chat|mcp --egress PROFILE`, `agent-cli egress-profiles`, a "network" column in `agent-cli sessions`. Web UI: a "Network" select in the new-session form, a column in the list, the profile on the session page. The bash tool's and the MCP server's descriptions no longer say "no network" outright |
| 12c | ConfigMap `egress-profiles` (`none`; `packages`: PyPI, npm, crates.io, Go modules, 1 GiB; `git`: `github.com`, `gitlab.com`, 512 MiB), mounted in the dispatcher. Sandbox image: `git`, `python3`, `py3-pip`, `nodejs`, `npm` (230 MB). `task egress:verify` rewritten around the profiles (27 checks); `mcp:verify` +2 (the MCP Inspector with and without `--egress packages`); `ui:verify` +2 (the form offers the profiles; a session started with `packages` shows it). `task agent:run|chat EGRESS=…` |
| 12d | Docs: ADR-0035 (and a dated note on ADR-0034), "Network for a session" in the getting-started guide, architecture, security, this log, release v0.7.0 |

What `task egress:verify` proves, in three parts:

1. **`none`, the default:** commands get the proxy settings; https and http to example.com are refused, with an audit line naming the session, owner, pod and profile; around the proxy, the name does not resolve and an address is dropped by Cilium; skipping the relay gets 407; a warm sandbox is refused ("the sandbox has no session"). The dispatcher offers `git`, `none` and `packages`; an unknown profile is refused and claims no sandbox.
2. **The shipped profiles:** under `packages`, `pip install six` (in a venv) and `npm install is-number` work, the audit shows the bytes from `files.pythonhosted.org`, and `git clone` from GitHub is refused; a CONNECT to `pypi.org` carrying TLS for `github.com` is closed before it reaches the host. Under `git`, `git clone https://github.com/octocat/Hello-World` works and PyPI is refused.
3. **A test profile** added to the ConfigMap (Flux suspended): it is offered without a restart; plain http to example.com works; an allowed name that resolves inside the cluster is refused; the 96 KiB cap cuts the session off without affecting another. Flux then restores the ConfigMap, and the running test session loses its hosts: example.com is refused as not on its list.

## Problems found on the way

1. **A check that would have passed for the wrong reason.** After the restore, the test session is refused anyway: it is over its byte cap. The check now reads the audit reason, which the proxy decides host first, so it tells "not on the list" from "cap reached".
2. **Clippy and `Result<_, Response>`.** axum's `Response` is too large for an `Err` variant (`result_large_err`); profile refusals use a small type that turns into a response.

## Verification

**Rust: 77 tests** (was 70): profiles (none always there, re-read on every use, bad entries refused, an unreadable file leaves `none`), the dispatcher's profile choice and lookup end to end (and a change to the file reaching a running session, a removed profile allowing nothing), the store migration, the agent loop keeping the profile and telling the model, the proxy switching a session's profile between connections. Shown able to fail: the dispatcher ignoring the requested profile, the proxy using a fixed list, and the agent loop dropping the profile each fail their tests.

**Shown able to fail (cluster):** with `github.com` added to the `packages` profile in the ConfigMap (Flux suspended), the clone under `packages` succeeded and its check failed; the other 26 passed:

```
FAIL packages: git clone: exit code: 0
```

The check's part 3 then resumed Flux, which removed `github.com` again.

**Model-free: `task up MODEL=none` from scratch: 235 checks, 181 passed, 0 failed, 54 skipped.**

**Full mode, the release gate: `task down && task up` from scratch: 231 checks, 231 passed, 0 failed, 0 skipped** (221 before, plus 6 in `egress:verify`, 2 in `ui:verify`, 2 in `mcp:verify`).
