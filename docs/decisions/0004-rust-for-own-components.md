# ADR-0004: Rust for the project's own components

- Status: Superseded by [ADR-0009](0009-own-agent-runtime-in-rust.md)
- Date: 2026-11-26

## Context

The project owner wants its own code written in Rust. Anthropic publishes official SDKs for Python, TypeScript, Java, Go, Ruby, C# and PHP, but not for Rust. The self-hosted worker helpers (`EnvironmentWorker`, the work poller) exist only in the Python, TypeScript and Go SDKs and in the `ant` CLI. The Environments Work endpoints and the Managed Agents session and event endpoints are documented REST APIs.

## Decision

- Write the project's own components in Rust, starting with the session client (step 4).
- Call the Claude API over plain HTTPS (`reqwest`, `serde`, server-sent events), following the documented REST shapes and the `managed-agents-2026-04-01` beta header. No unofficial or OpenAI-compatible SDKs.
- Keep Anthropic's published dispatcher and sandbox images for tool execution. A Rust worker against the Environments Work API is a later extension (step 6), not a requirement.
- Use `kube-rs` for any Kubernetes interaction from Rust.

## Consequences

- No SDK conveniences: event types, stream reconnection and error handling must be written and tested by hand against the documentation.
- API drift in the beta must be tracked manually.
- Static musl binaries in small images, cross-compiled on the host for `aarch64-unknown-linux-musl`.

## Alternatives considered

- **Python:** least effort, but not what the project owner wants.
- **Go:** has an official SDK with worker helpers, but not what the project owner wants.
- **Community Rust crates:** unofficial; their coverage of the Managed Agents beta is unknown.
