# syntax=docker/dockerfile:1
# Images for the project's Rust binaries, one target per image:
#   docker build --target sandbox-worker ...   (task image:sandbox-worker)
#   docker build --target dispatcher ...       (task image:dispatcher)
#   docker build --target agent-loop ...       (task image:agent-loop)
#   docker build --target agent-cli ...        (task image:agent-cli, scheduled runs)
#   docker build --target egress-proxy ...     (task image:egress-proxy)
# Built natively per architecture: arm64 and amd64 runners for the published images (publish-images.yml,
# ADR-0038), or the local Docker (Colima) for development; base images pinned by digest (docs/versions.md).

FROM rust:1.97.1-alpine@sha256:3c38f3f82c2f3d73da3b38e18d279393a04cb43ddded0e35088a8c3324d40900 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p sandbox-worker -p dispatcher -p agent-loop -p agent-cli -p egress-proxy \
 && cp target/release/sandbox-worker target/release/dispatcher target/release/agent-loop target/release/agent-cli \
       target/release/egress-proxy /

# Sandbox pods: the binary plus the shell tools the agent's `bash` tool uses. bash for the bash tool;
# coreutils/findutils/grep/sed so common commands behave like on a dev box; curl so the demo can show
# that the network is closed; tini reaps orphaned processes and forwards signals. git, python3 (pip
# in a venv) and nodejs/npm for sessions whose egress profile allows their hosts (ADR-0035); they
# reach them through the egress proxy like every other command.
FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf AS sandbox-worker
RUN apk add --no-cache bash coreutils curl findutils grep sed tini git python3 py3-pip nodejs npm
COPY --from=build /sandbox-worker /usr/local/bin/sandbox-worker
# Overridden per container in the pod spec (relay 1000, executor 1001).
USER 65534:65534
ENTRYPOINT ["/sbin/tini", "--", "/usr/local/bin/sandbox-worker"]

# Dispatcher: a static binary and nothing else. It reaches the API server with the in-cluster CA
# from its service-account mount, so it needs no system certificates, and it handles SIGTERM itself.
FROM scratch AS dispatcher
COPY --from=build /dispatcher /dispatcher
USER 65532:65532
ENTRYPOINT ["/dispatcher"]
CMD ["serve"]

# Agent loop: a static binary and nothing else. It talks plain HTTP to Ollama and the dispatcher.
FROM scratch AS agent-loop
COPY --from=build /agent-loop /agent-loop
USER 65532:65532
ENTRYPOINT ["/agent-loop"]

# agent-cli for scheduled runs (CronJob in agent-control, ADR-0022): a static binary and nothing else.
FROM scratch AS agent-cli
COPY --from=build /agent-cli /agent-cli
USER 65532:65532
ENTRYPOINT ["/agent-cli"]

# Egress proxy (ADR-0034): a static binary and nothing else. It never terminates the sandboxes' TLS
# (tunnels are carried as they are), so it needs no system certificates either; it trusts only the
# in-cluster CA, for the dispatcher.
FROM scratch AS egress-proxy
COPY --from=build /egress-proxy /egress-proxy
USER 65532:65532
ENTRYPOINT ["/egress-proxy"]
