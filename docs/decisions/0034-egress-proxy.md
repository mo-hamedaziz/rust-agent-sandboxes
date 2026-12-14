# ADR-0034: An egress proxy is the sandboxes' only way out

- Status: Accepted
- Date: 2026-12-08
- Implements: step 11

## Context

Sandboxes reach the dispatcher and nothing else ([ADR-0010](0010-sandbox-egress-dispatcher-only.md)). That is the right default, but real work needs some network: installing packages, cloning a repository. Opening Cilium egress per host does not work well: policies are per pod label, not per session; DNS names map to many changing addresses; and nothing would record who reached what.

## Decision

**One Rust egress proxy, in its own namespace `agent-egress`, is the only path from a sandbox to the internet.** Cilium still drops every direct connection from a sandbox, and DNS still answers only the internal names a sandbox needs.

**The path:** command → `http(s)_proxy=http://127.0.0.1:3128` → the relay's forwarder → TLS → `egress-proxy.agent-egress:3128` → host.
- The executor sets the proxy variables for every command. Nothing else changes for tools: curl, pip, npm and git all read them.
- The relay listens on the pod's loopback, replaces any `Proxy-Authorization` with the pod's own token, and passes the connection on over TLS from the in-cluster CA. It decides nothing itself.
- **A second token with its own audience.** The relay gets a projected token with the audience `agent-egress`, beside its `agent-dispatcher` one. The proxy talks to the internet, so it must never hold a token the dispatcher would accept. The executor still mounts no token.

**Who:** for each connection the proxy:
- runs a TokenReview on the token (audience `agent-egress`), which must belong to the `sandbox` service account and be bound to a pod;
- asks the dispatcher which session that pod belongs to (`GET /v1/egress/pods/{pod}?uid=`), as its own service account. The dispatcher accepts that identity for this lookup only, and refuses it everything else.

A warm sandbox without a session, a recreated pod (new UID), or an ended session gets nothing. There is no cache, so egress stops as soon as the session ends.

**Where:**
- **Names, not addresses:** a host must be a name on the allow-list. Entries are exact (`pypi.org`) or `*.domain` for subdomains. IP literals are refused.
- **Ports:** CONNECT goes to port 443 only, plain HTTP to port 80 only.
- **Public addresses only:** the proxy resolves the name itself and connects only to public addresses. An allowed name that resolves to a cluster, host or private address is refused. The proxy's Cilium policy draws the same line: public CIDRs on 80/443 only.

**What:**
- **TLS for the host asked for:** a CONNECT tunnel must start with a TLS ClientHello whose server name (SNI) is the CONNECT host. Otherwise the tunnel is closed before a byte reaches the host. So an allowed name cannot carry another protocol, or TLS for another site on the same servers.
- **Plain HTTP, one request at a time:** a request is forwarded alone, rewritten to the host, with its proxy and hop-by-hop headers removed and `Connection: close`. Chunked request bodies are refused.

**How much:** a byte cap per session, both directions together (256 MiB by default). A connection that would cross it is cut, and later connections of that session are refused.

**Audit:** one line per connection: pod, session, owner, method, host, port, bytes each way, duration, verdict (`allowed`, `denied`, `cut`, `error`) and reason.

**The allow-list in this step:** one list for every session, `ALLOW_HOSTS` on the proxy's Deployment, **empty**. So every session still has no network by default. The checks prove the mechanism with a test list. Step 12 replaces this with profiles chosen per session.

## Consequences

- Sandboxes can be given network access deliberately, host by host, with a record of every connection. Without a list they have none, as before.
- **Allowed hosts can carry data out.** A host that accepts uploads (a package index, a git server) can receive what a session sends. The cap bounds how much, and the audit says where. Read-only mirrors are a later improvement.
- **The proxy checks names, not content.** Inside a tunnel, TLS hides the HTTP `Host` header, so a server that serves several sites behind one certificate name could be asked for another of them. The server-name check closes the plain version of that. Encrypted Client Hello would be refused (its outer name is not the host).
- **The counts live in memory.** The cap and the counts reset when the proxy restarts, and it runs as one replica.
- **New pieces:**
  - the `egress-proxy` crate and image;
  - namespace `agent-egress`, with its policies;
  - certificate `egress-proxy-tls`;
  - a dispatcher route;
  - a second projected token in every sandbox.

  The sandbox policy gains one destination: the proxy, which a command can reach directly, but without a token it gets 407.

## Alternatives considered

- **Cilium FQDN policies per host:** they apply per pod label, not per session; they have no byte cap or audit of bytes; and allowing DNS for those names would reopen DNS as a channel.
- **The proxy inside each sandbox pod:** a component that talks to the internet would sit next to model-written commands, and every sandbox would hold internet egress.
- **An off-the-shelf proxy (Squid, Envoy):** none checks a pod's Kubernetes token against a session at the dispatcher without extra plumbing. The project's code is Rust, and the needed subset (CONNECT, plain HTTP, SNI check, cap, audit) is small.
- **Reusing the relay's dispatcher token:** simpler, but the internet-facing proxy could then replay sandbox tokens to the dispatcher.

## Note (2026-12-09)

As planned above, step 12 replaced `ALLOW_HOSTS` (one list for every session) with egress profiles chosen per session: [ADR-0035](0035-egress-profiles.md). The rest of this decision stands.
