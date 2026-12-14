#!/usr/bin/env python3
"""Build the project's diagrams as self-contained HTML (light and dark), following the
diagram-design skill (github.com/cathrynlavery/diagram-design, default skin).

    python3 docs/diagrams/build.py          # writes docs/diagrams/<slug>.html and <slug>-dark.html

Geometry is written once per diagram; the two skins differ only in tokens. Every coordinate,
size and gap sits on the 4px grid. Arrows are drawn before boxes; every arrow label sits on an
opaque paper mask with an 8px gap from its stroke.
"""

from pathlib import Path

OUT = Path(__file__).resolve().parent

# --- skins (style-guide.md, default) ------------------------------------------------------------
LIGHT = dict(
    name="light", paper="#f5f5f5", paper2="#ececec", ink="#2d3142", ink_rgb=(45, 49, 66),
    muted="#4f5d75", muted_rgb=(79, 93, 117), soft="#5a6580", soft_rgb=(90, 101, 128),
    accent="#bf4520", accent_rgb=(191, 69, 32), accent_tint="rgba(191,69,32,0.08)",
    link="#2e5aa8", backend_fill="#ffffff",
)
DARK = dict(
    name="dark", paper="#2d3142", paper2="#393e53", ink="#f5f5f5", ink_rgb=(245, 245, 245),
    muted="#bfc0c0", muted_rgb=(191, 192, 192), soft="#949eb2", soft_rgb=(148, 158, 178),
    accent="#f08a59", accent_rgb=(240, 138, 89), accent_tint="rgba(240,138,89,0.10)",
    link="#739fdf", backend_fill="#393e53",
)
SANS = "'Geist', system-ui, sans-serif"
MONO = "'Geist Mono', ui-monospace, monospace"
SERIF = "'Instrument Serif', 'Noto Serif', serif"
FONT_LINK = ("https://fonts.googleapis.com/css2?family=Instrument+Serif:ital@0;1"
             "&family=Geist:wght@400;500;600&family=Geist+Mono:wght@400;500;600&display=swap")


def rgba(rgb, a):
    return f"rgba({rgb[0]},{rgb[1]},{rgb[2]},{a})"


def esc(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def up4(v):
    v = int(round(v + 0.4999))
    return v + (-v % 4)


def mono_w(text, size, track):
    """Mask width for mono text: 0.62em per char plus tracking, 6px padding each side."""
    return up4(len(text) * size * (0.62 + track) + 12)


class Svg:
    def __init__(self, skin, slug, w, h, title, desc):
        self.s, self.slug, self.w, self.h = skin, slug, w, h
        self.title, self.desc = title, desc
        self.zones, self.arrows, self.labels, self.nodes, self.extra = [], [], [], [], []

    # -- primitives ------------------------------------------------------------------------------
    def zone(self, x, y, w, h, label):
        s = self.s
        lw = mono_w(label, 7, 0.14)
        self.zones.append(
            f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="8" fill="{rgba(s["ink_rgb"], 0.02)}" '
            f'stroke="{rgba(s["ink_rgb"], 0.10)}" stroke-width="0.8"/>\n'
            f'<rect x="{x + 12}" y="{y + 4}" width="{lw}" height="12" rx="2" fill="{s["paper"]}"/>\n'
            f'<text x="{x + 12 + lw / 2:g}" y="{y + 13}" fill="{s["soft"]}" font-size="7" font-family="{MONO}" '
            f'text-anchor="middle" letter-spacing="0.14em">{esc(label)}</text>')

    def node(self, x, y, w, h, kind, tag, name, sub):
        s = self.s
        fill, stroke, tag_stroke, tag_text = {
            "focal": (s["accent_tint"], s["accent"], rgba(s["accent_rgb"], 0.50), s["accent"]),
            "backend": (s["backend_fill"], s["ink"], rgba(s["ink_rgb"], 0.40), s["ink"]),
            "store": (rgba(s["ink_rgb"], 0.05), s["muted"], rgba(s["muted_rgb"], 0.50), s["muted"]),
            "external": (rgba(s["ink_rgb"], 0.03), rgba(s["ink_rgb"], 0.30), rgba(s["ink_rgb"], 0.22), s["soft"]),
            "input": (rgba(s["muted_rgb"], 0.10), s["soft"], rgba(s["soft_rgb"], 0.40), s["soft"]),
        }[kind]
        tw = mono_w(tag, 7, 0.08) - 4
        cx = x + w / 2
        self.nodes.append(
            f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="{s["paper"]}"/>\n'
            f'<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="6" fill="{fill}" stroke="{stroke}" stroke-width="1"/>\n'
            f'<rect x="{x + 8}" y="{y + 6}" width="{tw}" height="12" rx="2" fill="transparent" stroke="{tag_stroke}" stroke-width="0.8"/>\n'
            f'<text x="{x + 8 + tw / 2:g}" y="{y + 15}" fill="{tag_text}" font-size="7" font-family="{MONO}" '
            f'text-anchor="middle" letter-spacing="0.08em">{esc(tag)}</text>\n'
            f'<text x="{cx:g}" y="{y + h / 2 + 4:g}" fill="{s["ink"]}" font-size="12" font-weight="600" '
            f'font-family="{SANS}" text-anchor="middle">{esc(name)}</text>\n'
            f'<text x="{cx:g}" y="{y + h / 2 + 20:g}" fill="{s["muted"]}" font-size="9" font-family="{MONO}" '
            f'text-anchor="middle">{esc(sub)}</text>')

    def _stroke(self, role):
        s = self.s
        return {"muted": (s["muted"], "arrow", "1.2"), "accent": (s["accent"], "arrow-accent", "1.4"),
                "link": (s["link"], "arrow-link", "1.2")}[role]

    def path(self, d, role="muted", dashed=False, marker=True):
        color, mk, width = self._stroke(role)
        dash = ' stroke-dasharray="4,3"' if dashed else ""
        end = f' marker-end="url(#{mk})"' if marker else ""
        w = "1" if dashed else width
        self.arrows.append(f'<path d="{d}" fill="none" stroke="{color}" stroke-width="{w}"{dash}{end}/>')

    def label(self, cx, y_stroke, text, role="muted", side="above", x_stroke=None):
        """Arrow label on an opaque mask, 8px from its stroke: above/below a horizontal segment
        at y_stroke, or right of a vertical segment at x_stroke (centered on cx as the y)."""
        s = self.s
        color = {"muted": s["soft"], "accent": s["accent"], "link": s["link"]}[role]
        w = mono_w(text, 8, 0.06)
        if side == "right":
            x, y = x_stroke + 8, cx - 6
            tx = x + w / 2
        else:
            x = cx - w / 2
            y = y_stroke - 20 if side == "above" else y_stroke + 8
            tx = cx
        self.labels.append(
            f'<rect x="{x:g}" y="{y:g}" width="{w}" height="12" rx="2" fill="{s["paper"]}"/>\n'
            f'<text x="{tx:g}" y="{y + 9:g}" fill="{color}" font-size="8" font-family="{MONO}" '
            f'text-anchor="middle" letter-spacing="0.06em">{esc(text)}</text>')

    def stop(self, x, y):
        """Stop bar ending a blocked path at a trust boundary."""
        self.arrows.append(f'<line x1="{x}" y1="{y - 8}" x2="{x}" y2="{y + 8}" stroke="{self.s["ink"]}" stroke-width="2"/>')

    def raw(self, svg):
        self.extra.append(svg)

    def legend(self, y, items):
        """items: ("box", kind, text) | ("line", role, dashed, text) | ("stop", text)."""
        s = self.s
        out = [f'<line x1="24" y1="{y}" x2="{self.w - 24}" y2="{y}" stroke="{rgba(s["ink_rgb"], 0.10)}" stroke-width="0.8"/>',
               f'<text x="24" y="{y + 16}" fill="{s["muted"]}" font-size="8" font-family="{MONO}" letter-spacing="0.18em">LEGEND</text>']
        x, ly = 24, y + 32
        fills = {
            "focal": (s["accent_tint"], s["accent"]), "backend": (s["backend_fill"], s["ink"]),
            "store": (rgba(s["ink_rgb"], 0.05), s["muted"]), "external": (rgba(s["ink_rgb"], 0.03), rgba(s["ink_rgb"], 0.30)),
            "input": (rgba(s["muted_rgb"], 0.10), s["soft"]),
        }
        for item in items:
            if item[0] == "box":
                f, st = fills[item[1]]
                out.append(f'<rect x="{x}" y="{ly - 8}" width="14" height="10" rx="2" fill="{f}" stroke="{st}" stroke-width="1"/>')
                text, sw = item[2], 20
            elif item[0] == "line":
                color, mk, width = self._stroke(item[1])
                dash = ' stroke-dasharray="4,3"' if item[2] else ""
                out.append(f'<line x1="{x}" y1="{ly - 3}" x2="{x + 28}" y2="{ly - 3}" stroke="{color}" '
                           f'stroke-width="{1 if item[2] else width}"{dash} marker-end="url(#{mk})"/>')
                text, sw = item[3], 36
            else:  # stop
                out.append(f'<line x1="{x}" y1="{ly - 3}" x2="{x + 20}" y2="{ly - 3}" stroke="{s["muted"]}" stroke-width="1" stroke-dasharray="4,3"/>')
                out.append(f'<line x1="{x + 24}" y1="{ly - 11}" x2="{x + 24}" y2="{ly + 5}" stroke="{s["ink"]}" stroke-width="2"/>')
                text, sw = item[1], 32
            out.append(f'<text x="{x + sw}" y="{ly}" fill="{s["muted"]}" font-size="8.5" font-family="{SANS}">{esc(text)}</text>')
            x += sw + up4(len(text) * 8.5 * 0.6) + 24
        self.extra.append("\n".join(out))

    # -- document ---------------------------------------------------------------------------------
    def svg(self):
        s, slug = self.s, self.slug
        defs = (
            f'<marker id="arrow" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{s["muted"]}"/></marker>\n'
            f'<marker id="arrow-accent" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{s["accent"]}"/></marker>\n'
            f'<marker id="arrow-link" markerWidth="8" markerHeight="6" refX="7" refY="3" orient="auto"><polygon points="0 0, 8 3, 0 6" fill="{s["link"]}"/></marker>')
        body = "\n".join(["<!-- zones -->", *self.zones, "<!-- arrows (before boxes) -->", *self.arrows,
                          "<!-- arrow labels -->", *self.labels, "<!-- nodes -->", *self.nodes, *self.extra])
        return (f'<svg viewBox="0 0 {self.w} {self.h}" xmlns="http://www.w3.org/2000/svg" role="img" '
                f'aria-labelledby="{slug}-title {slug}-desc">\n'
                f'<title id="{slug}-title">{esc(self.title)}</title>\n<desc id="{slug}-desc">{esc(self.desc)}</desc>\n'
                f'<defs>\n{defs}\n</defs>\n<rect width="100%" height="100%" fill="{s["paper"]}"/>\n{body}\n</svg>')

    def html(self, eyebrow):
        s = self.s
        return f"""<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>{esc(self.title)}</title>
  <link href="{FONT_LINK}" rel="stylesheet">
  <style>
    *, *::before, *::after {{ box-sizing: border-box; margin: 0; padding: 0; }}
    body {{ font-family: {SANS}; background: {s["paper"]}; color: {s["ink"]}; min-height: 100vh;
           display: flex; align-items: center; justify-content: center; padding: 3rem 2rem; }}
    .frame {{ max-width: 1200px; width: 100%; }}
    .diagram-container {{ width: 100%; overflow-x: auto; }}
    .eyebrow {{ font-family: {MONO}; font-size: 0.66rem; font-weight: 500; letter-spacing: 0.18em;
               text-transform: uppercase; color: {s["muted"]}; margin-bottom: 0.5rem; }}
    h1 {{ font-family: {SERIF}; font-size: clamp(1.5rem, 2.4vw + 0.75rem, 2rem); font-weight: 400;
         letter-spacing: -0.02em; line-height: 1.15; color: {s["ink"]}; margin-bottom: 1.5rem; }}
    svg {{ width: 100%; min-width: {self.w}px; display: block; }}
    @media print {{ .diagram-container {{ overflow-x: visible; }} svg {{ min-width: 0; }} }}
  </style>
</head>
<body>
  <div class="frame">
    <p class="eyebrow">{esc(eyebrow)}</p>
    <h1>{esc(self.title)}</h1>
    <div class="diagram-container">
{self.svg()}
    </div>
  </div>
</body>
</html>
"""


# --- 1. overview: runtime and trust zones (architecture, secure paved road) ----------------------
# 832 wide so it shows at 100% in GitHub's README column (about 838px); see docs/diagrams/README.md.
def overview(skin, slug):
    d = Svg(skin, slug, 832, 640, "Runtime and trust zones",
            "Architecture of rust-agent-sandboxes: the CLI (and its web UI proxy) and Ollama on the host, reaching the agent loop through a loopback Gateway, the agent loop and "
            "scheduled runs in agent-control, the dispatcher (TLS) and a gVisor sandbox in agent-sandboxes, "
            "and the sandbox's two allowed paths: a long-poll to the dispatcher, and the egress proxy in agent-egress, "
            "which lets a session reach allow-listed hosts only (none by default); direct internet egress is blocked.")
    d.zone(16, 40, 176, 376, "HOST")
    d.zone(224, 40, 176, 376, "NS AGENT-CONTROL")
    d.zone(432, 40, 208, 376, "NS AGENT-SANDBOXES")
    d.zone(432, 440, 208, 120, "NS AGENT-EGRESS")
    # arrows
    d.path("M104,152 V224 Q104,232 112,232 H240", "link")                 # cli -> loop
    d.path("M312,152 V200", "muted")                                      # scheduled run -> loop
    d.path("M288,264 V336 Q288,344 280,344 H176", "link")                 # loop -> Ollama
    d.path("M384,232 H464", "muted")                                      # loop -> dispatcher
    d.path("M536,312 V264", "accent")                                     # sandbox -> dispatcher
    d.path("M608,224 H736 Q744,224 744,216 V152", "muted")                # dispatcher -> K8s API
    d.path("M536,376 V464", "accent")                                     # sandbox -> egress proxy
    d.path("M608,496 H672", "muted")                                      # egress proxy -> internet
    d.path("M608,344 H700", "muted", dashed=True, marker=False)           # sandbox -> internet (blocked)
    d.stop(704, 344)
    # labels
    d.label(176, 232, "GATEWAY :8443", "link")
    d.label(176, None, "PROMPT", side="right", x_stroke=312)
    d.label(228, 344, "CHAT + TOOLS", "link")
    d.label(424, 232, "TLS :8081")
    d.label(288, None, "POLL TLS :8080", "accent", side="right", x_stroke=536)
    d.label(672, 224, "AUTH + CLAIMS")
    d.label(420, None, "PROXY TLS :3128", "accent", side="right", x_stroke=536)
    d.label(640, 496, "ALLOWED", side="below")
    d.label(704, 344, "DIRECT: BLOCKED", side="below")
    # nodes
    d.node(32, 88, 144, 64, "input", "CLI", "agent-cli", "terminal · UI · MCP")
    d.node(32, 312, 144, 64, "external", "LLM", "Ollama", "qwen3.5:9b · loopback")
    d.node(240, 88, 144, 64, "backend", "JOB", "Scheduled run", "CronJob · agent-cli")
    d.node(240, 200, 144, 64, "backend", "SVC", "agent-loop", "Rust · turns + SSE")
    d.node(464, 200, 144, 64, "backend", "SVC", "dispatcher", "Rust · MCP · https")
    d.node(464, 312, 144, 64, "focal", "POD", "Sandbox pod", "gVisor · relay+exec")
    d.node(672, 88, 144, 64, "external", "API", "Kubernetes API", "TokenReview · claims")
    d.node(464, 464, 144, 64, "backend", "SVC", "egress-proxy", "allow-list · cap · audit")
    d.node(672, 464, 144, 64, "external", "NET", "Internet", "allow-listed hosts only")
    d.legend(580, [("box", "focal", "gVisor sandbox"), ("box", "backend", "Rust service"),
                   ("box", "external", "External"), ("box", "input", "You"),
                   ("line", "link", False, "To or from the host"), ("line", "accent", False, "Sandbox egress"),
                   ("stop", "Blocked")])
    return d


# --- 2. tool-call path (sequence) ---------------------------------------------------------------
def sequence(skin, slug):
    s = skin
    d = Svg(skin, slug, 960, 584, "One tool call, end to end",
            "Sequence of one agent turn: the CLI creates a session, the agent loop asks the model, sends the "
            "tool call to the dispatcher over MCP, and the sandbox's relay picks it up on its long-poll, runs it "
            "in gVisor and posts the result back.")
    actors = [(88, "agent-cli", "host", "input"), (280, "agent-loop", "agent-control", "backend"),
              (472, "Ollama", "host · loopback", "external"), (664, "dispatcher", "agent-sandboxes", "backend"),
              (856, "Sandbox", "gVisor · relay", "focal")]
    tags = {"agent-cli": "CLI", "agent-loop": "SVC", "Ollama": "LLM", "dispatcher": "SVC", "Sandbox": "POD"}
    for cx, *_ in actors:
        d.zones.append(f'<line x1="{cx}" y1="88" x2="{cx}" y2="520" stroke="{rgba(s["ink_rgb"], 0.20)}" '
                       f'stroke-width="1" stroke-dasharray="3,3"/>')
    X = {a[1]: a[0] for a in actors}
    msgs = [  # (y, from, to, label, kind, label_x)
        (120, "agent-cli", "agent-loop", "POST /SESSIONS", "call", None),
        (152, "agent-loop", "dispatcher", "CREATE SESSION", "call", 376),
        (184, "dispatcher", "agent-loop", "SANDBOX READY", "return", 376),
        (216, "Sandbox", "dispatcher", "LONG-POLL", "call", None),
        (248, "agent-cli", "agent-loop", "SEND PROMPT", "call", None),
        (280, "agent-loop", "Ollama", "CHAT + TOOLS", "link", None),
        (312, "Ollama", "agent-loop", "TOOL CALL", "return", None),
        (344, "agent-loop", "dispatcher", "MCP TOOLS/CALL", "call", 376),
        (376, "dispatcher", "Sandbox", "TOOL CALL", "return", None),
        (440, "Sandbox", "dispatcher", "POST RESULT", "call", None),
        (472, "dispatcher", "agent-loop", "MCP RESULT", "headline", 568),
    ]
    for y, a, b, text, kind, lx in msgs:
        x1, x2 = X[a], X[b]
        step = 4 if x2 > x1 else -4  # stop the marker tip on the lifeline
        role, dashed = {"call": ("muted", False), "return": ("muted", True), "link": ("link", False),
                        "headline": ("accent", False)}[kind]
        d.path(f"M{x1},{y} H{x2 - step}", role, dashed=dashed)
        d.label(lx if lx else (x1 + x2) / 2, y, text, role)
    # self-message: run in /workspace
    sx = X["Sandbox"]
    d.path(f"M{sx},400 H{sx + 24} Q{sx + 32},400 {sx + 32},408 Q{sx + 32},416 {sx + 24},416 H{sx + 4}", "muted")
    w = mono_w("RUN TOOL", 8, 0.06)
    d.labels.append(f'<rect x="{sx + 40}" y="402" width="{w}" height="12" rx="2" fill="{s["paper"]}"/>\n'
                    f'<text x="{sx + 40 + w / 2:g}" y="411" fill="{s["soft"]}" font-size="8" font-family="{MONO}" '
                    f'text-anchor="middle" letter-spacing="0.06em">RUN TOOL</text>')
    for cx, name, sub, kind in actors:
        d.node(cx - 72, 24, 144, 56, kind, tags[name], name, sub)
    # two editorial callouts in the bottom margin, leaders ending on the lifelines' feet
    d.raw(f'<text x="24" y="556" fill="{s["ink"]}" font-size="14" font-style="italic" font-family="{SERIF}">'
          f'the loop calls the model again with the result, until it answers</text>\n'
          f'<path d="M 232 540 Q 260 532 280 524" fill="none" stroke="{rgba(s["ink_rgb"], 0.40)}" stroke-width="1" stroke-dasharray="4,3"/>\n'
          f'<circle cx="280" cy="522" r="2" fill="{s["ink"]}"/>\n'
          f'<text x="936" y="556" fill="{s["ink"]}" font-size="14" font-style="italic" font-family="{SERIF}" text-anchor="end">'
          f'claims a warm pod; checks every relay token</text>\n'
          f'<path d="M 704 540 Q 680 532 664 524" fill="none" stroke="{rgba(s["ink_rgb"], 0.40)}" stroke-width="1" stroke-dasharray="4,3"/>\n'
          f'<circle cx="664" cy="522" r="2" fill="{s["ink"]}"/>')
    return d


# --- 3. the sandbox pod (architecture) ----------------------------------------------------------
def sandbox_pod(skin, slug):
    d = Svg(skin, slug, 960, 392, "Inside a sandbox pod",
            "A gVisor sandbox pod with two containers: the relay holds the pod's token and the CA bundle and "
            "long-polls the dispatcher over TLS, and the executor runs the tools in /workspace without a "
            "token, reached over the pod's loopback; /workspace is a throwaway emptyDir or a named "
            "workspace's PVC.")
    o = 72  # centers the composition: 104..872 on the 960 canvas
    d.zone(272 + o, 56, 536, 160, "SANDBOX POD · GVISOR")
    d.path(f"M{304 + o},136 H{200 + o}", "accent")      # relay -> dispatcher
    d.path(f"M{480 + o},136 H{600 + o}", "muted")       # relay -> executor
    d.path(f"M{688 + o},168 V264", "muted", dashed=True)   # executor mounts the workspace volume
    d.label(252 + o, 136, "POLL + RESULTS", "accent")
    d.label(540 + o, 136, "127.0.0.1:7070")
    d.label(240, None, "/WORKSPACE", side="right", x_stroke=688 + o)
    d.node(40 + o, 104, 160, 64, "backend", "SVC", "dispatcher", "https :8080")
    d.node(304 + o, 104, 176, 64, "backend", "CTR", "relay", "pod token · CA bundle")
    d.node(600 + o, 104, 176, 64, "focal", "CTR", "executor", "uid 1001 · no token")
    d.node(600 + o, 264, 176, 64, "store", "VOL", "workspace", "emptyDir · or named PVC")
    d.legend(336, [("box", "focal", "Runs model-written commands"), ("box", "backend", "Holds credentials or serves"),
                   ("box", "store", "Volume"),
                   ("line", "accent", False, "Only path out of the pod"), ("line", "muted", False, "Pod loopback"),
                   ("line", "muted", True, "Volume mount")])
    return d


# --- 4. path to Ollama (architecture, secure paved road) ----------------------------------------
def ollama_path(skin, slug):
    s = skin
    d = Svg(skin, slug, 960, 448, "How pods reach the model",
            "Path from the agent loop to Ollama: a selectorless Service resolves to the Colima gateway, "
            "which forwards to Ollama on the host's loopback; pods outside agent-control are blocked at the "
            "cluster boundary.")
    d.zone(24, 56, 432, 280, "KIND CLUSTER")
    d.zone(504, 56, 208, 280, "COLIMA VM")
    d.zone(744, 56, 192, 280, "HOST")
    d.path("M184,136 H280", "link")
    d.path("M440,136 H536", "link")
    d.path("M680,136 H776", "accent")
    d.path("M184,264 H452", "muted", dashed=True, marker=False)
    d.stop(456, 264)
    d.label(232, 136, "HTTP :11434", "link")
    d.label(488, 136, "ENDPOINTSLICE", "link")
    d.label(728, 136, "TO 127.0.0.1", "accent")
    d.label(320, 264, "BLOCKED", side="below")
    d.node(40, 104, 144, 64, "backend", "POD", "agent-loop", "ns agent-control")
    d.node(280, 104, 160, 64, "backend", "SVC", "Service ollama", "→ 192.168.5.2:11434")
    d.node(536, 104, 144, 64, "external", "GW", "Colima gateway", "192.168.5.2")
    d.node(776, 104, 144, 64, "focal", "LLM", "Ollama", "127.0.0.1:11434")
    d.node(40, 232, 144, 64, "external", "POD", "Any other pod", "other namespaces")
    d.raw(f'<text x="504" y="364" fill="{s["ink"]}" font-size="14" font-style="italic" font-family="{SERIF}">'
          f'port 53 stays open: it is the nodes\' DNS</text>\n'
          f'<path d="M 608 348 V 172" fill="none" stroke="{rgba(s["ink_rgb"], 0.40)}" stroke-width="1" stroke-dasharray="4,3"/>\n'
          f'<circle cx="608" cy="170" r="2" fill="{s["ink"]}"/>')
    d.legend(384, [("box", "focal", "The model"), ("box", "backend", "Workload or Service"), ("box", "external", "Infrastructure"),
                   ("line", "link", False, "Allowed HTTP path"), ("line", "accent", False, "Into the host"),
                   ("stop", "Blocked (deny-host-loopback)")])
    return d


# --- 5. artifact flow (architecture) ------------------------------------------------------------
def artifact_flow(skin, slug):
    d = Svg(skin, slug, 960, 416, "From the repository to the cluster",
            "Artifact flow: manifests are pushed as OCI artifacts and images are built into the local registry; "
            "Flux pulls the artifacts and applies the platform layer, then the apps layer, whose image digests "
            "are pinned in git.")
    d.zone(24, 56, 176, 280, "HOST · GIT")
    d.zone(504, 56, 432, 280, "KIND CLUSTER")
    d.path("M184,120 H312 Q320,120 320,128 V168", "muted")                                 # kubernetes/ -> registry
    d.path("M184,280 H344 Q352,280 352,272 V232", "muted")                                 # rust/ -> registry
    d.path("M112,248 V152", "muted", dashed=True)                                          # rust/ pins digest in kubernetes/
    d.path("M440,184 H600 Q608,184 608,176 V152", "accent")                                # registry -> Flux
    d.path("M440,216 H704 Q712,216 712,224 V280 Q712,288 720,288 H776", "muted")          # registry -> apps (images)
    d.path("M680,104 H776", "muted")                                                       # Flux -> platform
    d.path("M680,136 H736 Q744,136 744,144 V256 Q744,264 752,264 H776", "muted")          # Flux -> apps
    d.path("M848,152 V248", "muted", dashed=True)                                          # platform before apps
    d.label(248, 120, "FLUX PUSH")
    d.label(264, 280, "DOCKER BUILD")
    d.label(200, None, "PIN DIGEST", side="right", x_stroke=112)
    d.label(520, 184, "OCI ARTIFACTS", "accent")
    d.label(572, 216, "PULL IMAGES", side="below")
    d.label(728, 104, "APPLY")
    d.label(200, None, "APPLY", side="right", x_stroke=744)
    d.label(200, None, "READY FIRST", side="right", x_stroke=848)
    d.node(40, 88, 144, 64, "input", "DIR", "kubernetes/", "manifests")
    d.node(40, 248, 144, 64, "input", "DIR", "rust/", "Cargo workspace")
    d.node(280, 168, 160, 64, "store", "OCI", "Local registry", "kind-registry:5000")
    d.node(536, 88, 144, 64, "focal", "GITOPS", "Flux", "polls :latest · 1 min")
    d.node(776, 88, 144, 64, "backend", "LAYER", "Platform layer", "agent-sandbox · PKI")
    d.node(776, 248, 144, 64, "backend", "LAYER", "Apps layer", "namespaces · workloads")
    d.legend(360, [("box", "focal", "Reconciler"), ("box", "input", "Source in git"), ("box", "store", "Registry"),
                   ("box", "backend", "Applied layer"), ("line", "accent", False, "Artifacts Flux pulls"),
                   ("line", "muted", True, "Ordering / pinning")])
    return d


DIAGRAMS = [
    ("overview", "Architecture · rust-agent-sandboxes", overview),
    ("tool-call", "Sequence · rust-agent-sandboxes", sequence),
    ("sandbox-pod", "Architecture · rust-agent-sandboxes", sandbox_pod),
    ("ollama-path", "Architecture · rust-agent-sandboxes", ollama_path),
    ("artifact-flow", "Architecture · rust-agent-sandboxes", artifact_flow),
]

if __name__ == "__main__":
    for slug, eyebrow, build in DIAGRAMS:
        for skin, suffix in ((LIGHT, ""), (DARK, "-dark")):
            d = build(skin, slug + suffix)
            (OUT / f"{slug}{suffix}.html").write_text(d.html(eyebrow))
            print(f"wrote docs/diagrams/{slug}{suffix}.html")
