# Documentation

| Document | Holds | Updated when |
|---|---|---|
| [README.md](../README.md) | Overview, features, quickstart | Any change to what the project does or how it is started |
| [getting-started.md](getting-started.md) | Requirements, cost, every task, expected output, the demo recording | Any new task or requirement |
| [architecture.md](architecture.md) | Trust zones, session lifecycle, how the pieces fit and talk to each other, network policies | Any component, flow or policy change |
| [security.md](security.md) | Credentials and trust, limitations and security notes | Any credential, trust or known-limit change |
| [comparison.md](comparison.md) | How the project differs from Claude Managed Agents | Any change to a row |
| [roadmap.md](roadmap.md) | Current status, roadmap steps, later improvements | Every step |
| [releasing.md](releasing.md) | Versioning, the release process, the list of releases | Every release |
| [../CHANGELOG.md](../CHANGELOG.md) | Every change, newest first ([Keep a Changelog](https://keepachangelog.com/en/1.1.0/) style) | Every commit that changes behavior or docs |
| [versions.md](versions.md) | Pinned versions, digests, checksums | Any version bump |
| [decisions/](decisions/) | One ADR per decision, never rewritten; superseded by a new ADR | Any decision |
| [steps/](steps/) | What was built in each step, commands run, problems hit and how they were fixed | During each step |
| [releases/](releases/) | Release notes per version, also used as the GitHub release text | Every release |
| [diagrams/](diagrams/) | Diagram sources and the SVGs embedded in the docs; how to rebuild them | Any architecture change shown in a diagram |
| [HANDOVER.md](HANDOVER.md) and [../CLAUDE.md](../CLAUDE.md) | Session handover (state, decisions, next steps, how to resume) and the standing project rules | Handover: whenever an AI session reaches 60% context, and at the end of a work session |
| [../CONTRIBUTING.md](../CONTRIBUTING.md) | Repository layout, development checks, conventions | Any change to the layout or the way of working |

Each roadmap step ends with a commit that updates the status ([roadmap.md](roadmap.md)), the changelog and the step log, then is pushed to `origin/main`. Step logs are history: they describe the project as it was at that step and are not rewritten when later decisions change the design.
