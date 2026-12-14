# Diagrams

The project's diagrams, drawn with the [diagram-design](https://github.com/cathrynlavery/diagram-design) skill (MIT), default skin. They replaced the Mermaid diagrams on 2026-11-27.

| Diagram | Shown in | Type |
|---|---|---|
| `overview` | README, "Architecture" | Architecture, secure-paved-road pattern (trust zones, the sandbox's two egress paths, a blocked path). 832 px wide, not the usual 960, so it shows at 100% in GitHub's README column (about 838 px). |
| `tool-call` | architecture.md, "Tool-call path" | Sequence |
| `sandbox-pod` | architecture.md, "Sandbox pod" | Architecture |
| `ollama-path` | architecture.md, "Reaching Ollama on the host" | Architecture, secure-paved-road pattern |
| `artifact-flow` | architecture.md, "Artifact flow" | Architecture |

## Files

- `build.py`: the source. One function per diagram, written once and rendered in the light and dark skins.
- `<slug>.html`, `<slug>-dark.html`: the self-contained diagrams. They load Google Fonts when opened in a browser.
- `svg/<slug>.svg`, `svg/<slug>-dark.svg`: the exported SVGs that the Markdown embeds, using `<picture>` for light and dark mode. They are exported with `--system-fonts`, so they make no network request; GitHub shows SVGs in `<img>`, which cannot load web fonts anyway.

## Rebuilding

Edit `build.py`, then:

```bash
python3 docs/diagrams/build.py
SK=~/.claude/skills/diagram-design
for f in docs/diagrams/*.html; do
  python3 $SK/scripts/self_check.py "$f" && python3 $SK/scripts/verify_geometry.py "$f" || echo "FAIL $f"
done
for f in docs/diagrams/*.html; do
  python3 $SK/scripts/export_svg.py "$f" "docs/diagrams/svg/$(basename "${f%.html}").svg" --system-fonts
done
```

All ten files pass both checks. Each was also rendered and inspected at real size (`export_png.py`, Playwright), including the system-font fallback as GitHub shows it.

## Step 11 update (2026-12-08)

- `overview`: a fourth zone, `NS AGENT-EGRESS`, under the sandboxes, with `egress-proxy`; the sandbox reaches it over `PROXY TLS :3128`, and it reaches the internet (`ALLOWED`, allow-listed hosts only). The direct path stays blocked (`DIRECT: BLOCKED`). The canvas is 640 px high (was 504); the legend says "Sandbox egress" (was "Only sandbox egress"). 9 nodes; the files pass both checks.

## Step 8 update (2026-11-29)

- `overview`: agent-cli now reaches the agent loop through the Gateway on `127.0.0.1:8443` (label `GATEWAY :8443`, was `PORT-FORWARD`), and its sublabel names the web UI. Same 8 nodes; the files pass both checks.

## Step 7 update (2026-11-28)

- `overview`: added the **Scheduled run** node (CronJob running `agent-cli`) in agent-control with a PROMPT arrow into agent-loop. agent-cli's arrow now enters agent-loop from the left to make room. The dispatcher connectors are labelled `TLS :8081` and `POLL TLS :8080`, and its sublabel says https. 8 nodes.
- `sandbox-pod`: added the **workspace** volume (an emptyDir, or a named workspace's PVC), mounted by the executor with a dashed "Volume mount" line and a legend entry. The relay holds the CA bundle; the dispatcher serves https. 4 nodes.
- `artifact-flow`: the platform layer's sublabel names the PKI (cert-manager, trust-manager).
- Not drawn: the lend/take-back cycle of workspace volumes. A table in [step 7a](../steps/07a-workspaces.md) shows it.
- All ten files pass `self_check.py` and `verify_geometry.py`. The changed ones were rendered and inspected at real size, in both skins.

## What changed from the Mermaid versions

The skill redraws rather than converts, within a budget of 9 nodes, 12 arrows and 2 accents per diagram (5 lifelines for sequences). The cuts made:

| Diagram | Merged, moved or dropped |
|---|---|
| `overview` | Flux and the local registry moved to `artifact-flow`, so the overview shows only the runtime. The warm pool became part of the sandbox pod node. Added: the Kubernetes API (TokenReview and claims), the Internet node, and the blocked path that sandbox egress takes. |
| `tool-call` | The Kubernetes API lifeline was folded into dispatcher notes ("claims a warm pod; checks every relay token"), because sequences allow 5 lifelines. "Open event stream" was merged into session creation. The model's second call and the final SSE events became one note ("the loop calls the model again with the result, until it answers"). TokenReview is no longer drawn as a message. |
| `sandbox-pod` | Unchanged in content; uid and token facts moved into the node sublabels. |
| `ollama-path` | The Service and its EndpointSlice became one node. Added: the blocked path for every other pod (`deny-host-loopback`), and a note on the port-53 exception. |
| `artifact-flow` | The platform layer's parts (RuntimeClass, agent-sandbox, the verify namespace) became one node, and so did the apps layer's. Flux's source and kustomize controllers became one "Flux" node. The image path (build, digest pin, containerd pull), previously only in prose, was added. |
