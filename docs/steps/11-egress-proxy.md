# Step 11: Egress proxy

- Date: 2026-12-08
- Status: Done
- Decision: [ADR-0034](../decisions/0034-egress-proxy.md)

## Goal

Give sandboxes a controlled way out: one Rust egress proxy that decides, per session, which hosts a command may reach, how much it may move, and records every connection. Cilium keeps blocking every direct connection, and DNS stays internal. In this step the allow-list is one list for every session, and it is empty: no session has network by default. A test list proves the mechanism. Step 12 makes it a profile per session.

## What was built

| Part | Result |
|---|---|
| 11a | Crate `egress-proxy`: TLS listener, TokenReview (audience `agent-egress`, the `sandbox` account, bound to a pod), the pod's session from the dispatcher, the allow-list (exact names and `*.domain`, no IP literals), CONNECT to 443 and plain HTTP to 80 only, public addresses only, the ClientHello's server name must be the CONNECT host, plain HTTP as one request with `Connection: close` (chunked bodies refused), a byte cap per session, one audit line per connection. Dispatcher: `GET /v1/egress/pods/{pod}?uid=`, accepted from `EGRESS_CLIENTS` only and on that route only |
| 11b | The relay's forwarder on `127.0.0.1:3128`: it replaces any `Proxy-Authorization` with the pod's `agent-egress` token and passes the connection over TLS (in-cluster CA) to the proxy. The executor gives every command `http(s)_proxy` (both cases) and `no_proxy=localhost,127.0.0.1`, and nothing else from its environment |
| 11c | Namespace `agent-egress` (restricted Pod Security, CA bundle), the proxy's Deployment, Service, certificate `egress-proxy-tls` and `system:auth-delegator` binding; policies: default-deny, the proxy's CNP (ingress from sandbox pods on 3128; egress to the API server, the dispatcher's 8081, DNS, and public CIDRs on 80/443); the sandbox policy gains the proxy's name and port; the dispatcher accepts the proxy on 8081. Image `egress-proxy` (`scratch`). `task egress:verify` (21 checks); `sandbox:verify`'s direct-network checks bypass the proxy on purpose (`--noproxy '*'`) |
| 11d | Docs: ADR-0034, architecture (egress section, trust zones, policies), security (credentials, risks), this log, release v0.6.0 |

An audit line from the release gate, for a refused connection:

```
INFO egress pod=sandbox-4krq8 session=8b9003770d18 owner=egress-verify method=CONNECT host=example.com port=443 bytes_up=0 bytes_down=0 ms=45 verdict="denied" reason="host not on the allow-list"
```

An allowed one has the same fields, with the bytes each way and `verdict="allowed"`. The demo's `curl` in a sandbox now also leaves a line: refused, under the person who ran the demo (`owner=system:serviceaccount:agent-users:owner`).

What `task egress:verify` proves, in three parts:

1. **Default (empty list):** commands get the proxy settings; https and http to example.com are refused by the proxy, with an audit line naming the session, its owner and the pod; around the proxy, the name does not resolve and an address is dropped by Cilium; a command that talks to the proxy itself, skipping the relay, gets 407; a warm sandbox without a session is refused ("the sandbox has no session").
2. **A test list** (`example.com`, `kubernetes.default.svc.cluster.local`, a 96 KiB cap; Flux suspended for the change): example.com works over https and http (the control that the refusals in part 1 are the list); example.org is refused; a tunnel to example.com carrying TLS for example.org is closed before it reaches the host; an allowed name that resolves inside the cluster is refused as non-public; the cap cuts the session off after about ten requests, its next request is refused, and another session is not affected.
3. **Back to the default** (Flux resumed): the empty list is back, and example.com is refused again.

## Problems found on the way

1. **A half-close lost plain HTTP responses.** The first version handed the upstream's write half to the copy task by value. When the request was copied, the half was dropped, which sends a FIN. The Rust tests' upstream answered anyway; example.com's CDN does not answer a client that half-closes, so the cluster check got an empty reply (curl 52). The test upstream now behaves like those servers, which made the test fail, and the copy borrows the write half, so the connection stays open until the response is in.
2. **curl's exit code for a refused CONNECT differs between versions.** The checks first expected curl 56; the sandbox image's curl 8.23 returns 7 ("CONNECT tunnel failed, response 403"). The checks now read the proxy's answers instead (`%{http_connect} %{http_code}`): `403 000` is a refused CONNECT, `000 403` a refused plain request, `200 000` a tunnel accepted and then closed.
3. **Session ids recorded in a subshell.** `open` ran in `$(…)` and added the id to the cleanup list there, so the list stayed empty and `set -u` stopped the cleanup. The caller records the id now.
4. **The Cilium install timed out on a slow image pull** (the quay.io pull-through cache, first run of the day). Not related to this step; `task up` was run again once the agent was up.

The agent loop's instructions to the model still say the sandbox has no network. With the empty list that is true; step 12, which gives sessions a profile, changes them.

## Verification

**Rust: 70 tests** (was 50): the allow-list, the ClientHello parser, public addresses, the dispatcher's pod lookup (and who may call it), the forwarder's token handling, the commands' environment, and four end-to-end tests through the real forwarder, TLS and proxy to local upstreams (https and plain http allowed; every refusal; the byte cap; another session unaffected). Removing the server-name check, or treating "no session" as allowed, makes them fail.

**Shown able to fail (cluster):** with a non-empty default list (`ALLOW_HOSTS=example.com` on the Deployment, Flux suspended), part 1 fails:

```
FAIL default: https://example.com refused at CONNECT: want 403 000, got 200 200
FAIL default: http://example.com refused by the proxy: want 000 403, got 000 200
FAIL audit: no denied line for session c9352f8a42d3: none
PASS Flux restored the empty allow-list ()
PASS after the restore: https://example.com refused again (403 000)
```

Part 3 then put the empty list back (Flux resumed), and the next run passed all 21.

**Model-free: `task up MODEL=none`: `task egress:verify` 21 passed, 0 failed**, the other groups unchanged.

**Full mode, the release gate: `task down && task up` from scratch: 221 checks, 221 passed, 0 failed, 0 skipped** (200 before, plus the 21 of `task egress:verify`). Every earlier check still passes with the proxy settings in every command.
