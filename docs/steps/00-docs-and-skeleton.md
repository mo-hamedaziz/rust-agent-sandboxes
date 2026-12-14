# Step 0: documentation and repository skeleton

- Date: 2026-11-26
- Status: Done

## Goal

Set up the repository and its documentation before any code, so every later step has a place to record what it changes and why.

## What was done

1. Read the rendered `cma-sandboxes` 0.1.0 chart to understand the dispatcher and sandbox contract.
2. Recorded the decisions taken while planning as ADR-0001 to ADR-0007.
3. Wrote the README, architecture notes, version table, changelog and attribution.
4. Created the local repository at `~/Desktop/claude-agent-sandboxes` (branch `main`) and the private GitHub repository `mo-hamedaziz/claude-agent-sandboxes` as `origin`.

## Findings from reading the chart

- The parts that do the work (`cma-dispatcher`, `cma-sandbox-fetch`, `cma-sandbox-worker`) are Anthropic binaries shipped as images pinned by digest.
- The chart leaves the dispatcher's egress open.

## Machine state at the end of the step

| Item | State |
|---|---|
| Hardware | arm64 (aarch64) |
| Colima | Default profile, `vz`, virtiofs, 6 CPU / 12 GiB / 100 GiB, running; Docker 29.2.1 |
| Installed this step | `task` 3.54.0, `cilium` CLI v0.20.3, `flux` CLI 2.10.1 (Homebrew) |
| Already present | kind v0.31.0, kubectl v1.36.0, helm v4.1.4, jq, yq, zstd, openssl, uv, gh |

## Next

Step 1: cluster platform.
