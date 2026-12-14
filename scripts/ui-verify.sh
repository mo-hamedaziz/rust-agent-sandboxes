#!/usr/bin/env bash
# Checks the web UI in a real browser (task ui:verify, ADR-0028): `agent-cli ui` as the proxy, the
# agent loop through the Gateway, the real model. Needs the Playwright venv (task ui:browser).
set -uo pipefail
VENV=${UI_TEST_VENV:-$HOME/.cache/rust-agent-sandboxes/ui-test-venv}
[ -x "$VENV/bin/python" ] || { echo "FAIL ui: no Playwright venv at $VENV (task ui:browser)"; exit 1; }
LOG=$(mktemp)
rust/target/release/agent-cli ui --no-open --port 0 2>"$LOG" &
proxy=$!
trap 'kill $proxy 2>/dev/null; rm -f "$LOG"' EXIT
url=""
for _ in $(seq 50); do url=$(grep -o 'http://127.0.0.1:[0-9]*/?key=[0-9a-f]*' "$LOG" | head -1); [ -n "$url" ] && break; sleep 0.2; done
[ -n "$url" ] || { echo "FAIL ui: agent-cli ui did not start: $(cat "$LOG")"; exit 1; }
echo "PASS ui: agent-cli ui listens on $(sed 's|/?key=.*||' <<<"$url") (loopback only)"
shot=${UI_SCREENSHOT:-$(mktemp -t ui-session.XXXXXX).png}
"$VENV/bin/python" scripts/ui-test.py "$url" "$shot"
