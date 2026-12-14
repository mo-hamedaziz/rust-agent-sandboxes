"""Headless-browser test of the web UI (task ui:verify, ADR-0028), through `agent-cli ui`.

Drives a real Chromium: starts a session from the form, watches the model's tool call and answer
arrive live (no reload), and checks the guards: no cookie, no page; a cross-origin post is refused;
no console errors (a CSP violation would show here). With MODEL=none (ADR-0033) it checks the
notice that replaces the prompt forms and prints a SKIP line for the checks that need a turn.
Prints PASS/FAIL lines; exits 1 on a failure.
"""
import os
import re
import sys

from playwright.sync_api import sync_playwright

url, shot = sys.argv[1], sys.argv[2]
base = url.split("/?")[0]
failed = False
# MODEL=none (ADR-0033): no turn can run, so the UI shows a notice instead of the prompt forms.
no_model = os.environ.get("MODEL") == "none"


def check(ok, what, detail=""):
    global failed
    print(("PASS " if ok else "FAIL ") + what + ("" if ok else f": {detail}"))
    failed |= not ok


with sync_playwright() as p:
    browser = p.chromium.launch()
    ctx = browser.new_context()
    page = ctx.new_page()
    errors = []
    page.on("console", lambda m: m.type == "error" and errors.append(m.text))
    page.on("pageerror", lambda e: errors.append(str(e)))

    page.goto(url)
    check(page.url.endswith("/ui/sessions"), "ui: the link sets the cookie and opens the session list", page.url)

    if no_model:
        notice = page.locator("#no-model").count() == 1
        forms = page.locator("form[action='/ui/sessions']").count()
        check(notice and forms == 0, "model-free: the session list shows the notice instead of the prompt form",
              f"notice={notice} forms={forms}")
        print("SKIP ui: a session started from the form with a network profile, its live tool call and answer, "
              "the idle badge, deleting it (8 checks): needs a model (MODEL=none)")
        # No session to post to: the cross-origin guard is checked on the new-session form instead.
        post_path = "/ui/sessions"
    else:
        # The network choice lists the dispatcher's egress profiles, `none` selected (ADR-0035).
        options = page.locator("select[name=egress] option").evaluate_all("os => os.map(o => o.value)")
        chosen = page.locator("select[name=egress]").input_value()
        check(sorted(options) == ["git", "none", "packages"] and chosen == "none",
              "ui: the form offers the egress profiles, none by default", f"{options} {chosen}")
        page.fill("textarea[name=prompt]", "Run `uname -r` once, then tell me the kernel version in one sentence.")
        page.select_option("select[name=egress]", "packages")
        page.click("form[action='/ui/sessions'] button")
        page.wait_for_url(re.compile(r"/ui/sessions/[0-9a-f]{12}$"))
        sid = page.url.rsplit("/", 1)[1]
        check(True, f"ui: the form started session {sid}")
        net = page.locator("#egress").inner_text()
        check(net == "packages", "ui: the session runs with the chosen profile (network packages)", net)
        try:
            page.wait_for_selector(".ev.agent", timeout=120_000)
            live = True
        except Exception as e:  # noqa: BLE001
            live = False
        check(live, "ui: the tool call and the answer arrived live on the open page (no reload)")
        tools = " ".join(page.locator(".ev.tool").all_inner_texts())
        results = " ".join(page.locator(".ev.result").all_inner_texts())
        check("uname" in tools, "ui: the tool call is shown", tools[:120])
        check("gvisor" in results.lower(), "ui: its result shows the gVisor kernel", results[:120])
        page.wait_for_function("document.getElementById('state').textContent === 'Idle'", timeout=30_000)
        check(True, "ui: the state badge turned Idle when the turn ended")
        post_path = f"/ui/sessions/{sid}/messages"
    page.screenshot(path=shot, full_page=True)

    # Guards.
    other = browser.new_context().new_page()
    r = other.goto(base + "/ui/sessions")
    check(r.status == 403, "guard: a browser without the link's cookie gets nothing", r.status)
    r = ctx.request.post(
        base + post_path,
        headers={"Origin": "http://evil.example"},
        form={"text": "hi", "prompt": "hi"},
        max_redirects=0,
    )
    check(r.status == 403, "guard: a cross-origin post with the cookie is refused", r.status)

    if not no_model:
        page.once("dialog", lambda d: d.accept())
        page.click("form.danger button")
        page.wait_for_url(re.compile(r"/ui/sessions$"))
        check(sid not in page.content(), "ui: deleting the session removes it from the list")
    check(not errors, "ui: no console errors (CSP violations would show here)", errors[:3])
    browser.close()

sys.exit(1 if failed else 0)
