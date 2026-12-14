# ADR-0014: MIT License for the project's own code

- Status: Superseded by [ADR-0016](0016-apache-2.0-license.md)
- Date: 2026-11-27

## Context

Until now, the license for this repository's own code was left open. Some files are adapted from third-party work under Apache-2.0.

## Decision

- The project owner chose the **MIT License** for the repository's own code and documentation. It is in [`LICENSE`](../../LICENSE), and the Cargo workspace sets `license = "MIT"`.
- The adapted files stay under **Apache-2.0**. Each keeps its header naming the original, and [`NOTICE.md`](../../NOTICE.md) lists them.

## Consequences

- Anyone may reuse the project's own code with attribution.
- A file that mixes the two keeps the Apache-2.0 notice for the adapted parts.
- New files are MIT unless they are adapted from an Apache-2.0 source, in which case they get a header and a `NOTICE.md` entry.

## Alternatives considered

- **Apache-2.0 for everything:** one license, plus an explicit patent grant. It was not the owner's choice.
- **Dual MIT/Apache-2.0, common in Rust:** more paperwork than a personal proof of concept needs.
