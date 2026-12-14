# ADR-0016: Apache License 2.0 for the whole repository

- Status: Accepted
- Date: 2026-11-27
- Supersedes: [ADR-0014](0014-mit-license.md)
- Note (2026-12-05): the parts about adapted files are superseded by [ADR-0032](0032-original-work-only.md). No adapted file remains, `LICENSES/` is removed, and `NOTICE.md` holds only the project's copyright line. Apache-2.0 for the whole repository still holds.

## Context

[ADR-0014](0014-mit-license.md) put the project's own code under MIT, while the files adapted from third-party work stayed under Apache-2.0. The project owner then changed the license choice to Apache-2.0.

## Decision

- The whole repository is under the **Apache License 2.0**: original code, documentation, and the adapted files.
- [`LICENSE`](../../LICENSE) holds the license text, identical to the copy in `LICENSES/Apache-2.0.txt` (removed by ADR-0032).
- The Cargo workspace sets `license = "Apache-2.0"`.
- [`NOTICE.md`](../../NOTICE.md) holds the project's copyright line and the attribution for the adapted files.

## Consequences

- One license for every file. Adapted files keep their header naming the original, as Apache-2.0 section 4 requires for modified files.
- Apache-2.0 adds an explicit patent grant and requires redistributors to keep `NOTICE.md`.
- The MIT period lasted one commit (`b585315`) and published nothing under MIT beyond this private repository.

## Alternatives considered

- **Keep MIT (ADR-0014):** the owner chose Apache-2.0 instead.
- **Dual MIT/Apache-2.0:** not requested.
