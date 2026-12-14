"""Browser part of the demo recording (task demo:record): Chromium through `agent-cli ui`, recorded
as video by Playwright. Starts a session on a named workspace from the form, lets it run live, then
shows the workspaces, scheduled-runs and session-list pages, with a caption for each step.

    python docs/demo/ui-demo.py <output-dir>     (repository root, cluster up, agent-cli built)

Writes <output-dir>/ui.webm. Cleans up the session and workspace it created.
"""
import re
import subprocess
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

OUT = Path(sys.argv[1])
CLI = "rust/target/release/agent-cli"
SIZE = {"width": 1400, "height": 860}
WORKSPACE = "demo"
PROMPT = "Write today's date into notes.txt, then show me the file."


def caption(page, text):
    """A caption bar at the bottom of the page (added through the DevTools protocol, so the
    page's own CSP, which forbids inline code, is untouched)."""
    page.evaluate(
        """text => {
            let c = document.getElementById('demo-caption');
            if (!c) {
                c = document.createElement('div');
                c.id = 'demo-caption';
                Object.assign(c.style, {position: 'fixed', left: '0', right: '0', bottom: '0',
                    padding: '14px 24px', background: 'rgba(17,17,27,.92)', color: '#cdd6f4',
                    font: '600 17px system-ui, sans-serif', zIndex: 10,
                    borderTop: '1px solid #45475a'});
                document.body.appendChild(c);
            }
            c.textContent = text;
        }""",
        text,
    )


proxy = subprocess.Popen(
    [CLI, "ui", "--no-open", "--port", "0"], stderr=subprocess.PIPE, text=True
)
url = None
for line in proxy.stderr:
    m = re.search(r"http://127\.0\.0\.1:\d+/\?key=[0-9a-f]+", line)
    if m:
        url = m.group(0)
        break
if not url:
    sys.exit("agent-cli ui did not start")

session = None
try:
    with sync_playwright() as pw:
        browser = pw.chromium.launch()
        ctx = browser.new_context(
            viewport=SIZE,
            record_video_dir=str(OUT),
            record_video_size=SIZE,
            color_scheme="dark",
        )
        page = ctx.new_page()
        page.goto(url)
        caption(page, "The web UI: task ui opens it through a local proxy that adds your token")
        page.wait_for_timeout(3000)

        caption(page, "Start a session from the browser, on a named workspace")
        page.locator("textarea[name=prompt]").press_sequentially(PROMPT, delay=35)
        page.locator("input[name=workspace]").press_sequentially(WORKSPACE, delay=60)
        page.wait_for_timeout(800)
        page.click("form[action='/ui/sessions'] button")
        page.wait_for_url(re.compile(r"/ui/sessions/[0-9a-f]{12}$"))
        session = page.url.rsplit("/", 1)[1]
        caption(page, "Tool calls and results arrive live, as the agent works in its gVisor sandbox")
        page.wait_for_selector(".ev.agent", timeout=180_000)
        page.wait_for_function("document.getElementById('state').textContent === 'Idle'", timeout=60_000)
        page.wait_for_timeout(1000)
        page.evaluate("window.scrollTo(0, document.body.scrollHeight)")
        caption(page, "The answer, and the file it wrote in workspace 'demo'")
        page.wait_for_timeout(4500)

        page.goto(url.split("/?")[0] + "/ui/workspaces")
        caption(page, "Named workspaces keep /workspace between sessions")
        page.wait_for_timeout(3500)

        page.goto(url.split("/?")[0] + "/ui/schedules")
        caption(page, "Scheduled runs: CronJobs that send a prompt to the agent")
        page.wait_for_timeout(3500)

        page.goto(url.split("/?")[0] + "/ui/sessions")
        caption(page, "Sessions are stored with their history; a closed one continues on a new sandbox")
        page.wait_for_timeout(4000)

        video = page.video
        ctx.close()
        browser.close()
        Path(video.path()).rename(OUT / "ui.webm")
finally:
    proxy.terminate()
    if session:
        subprocess.run([CLI, "delete", session], check=False)
    subprocess.run([CLI, "workspaces", "delete", WORKSPACE], check=False)
