#!/usr/bin/env bash
# check-summary.sh: counts the PASS, FAIL and SKIP lines of the last `task up` (.checks.log). A SKIP
# line stands for the number of checks in its "(N checks)"; without a model (MODEL=none, ADR-0033)
# every check that needs a turn is reported here rather than silently left out.
set -uo pipefail
log=.checks.log
[ -f "$log" ] || { echo "no $log: run task up first"; exit 1; }
passed=$(grep -c '^ *PASS' "$log")
failed=$(grep -c '^ *FAIL' "$log")
skipped=$(grep '^ *SKIP' "$log" | sed -nE 's/.*\(([0-9]+) checks?\).*/\1/p' | awk '{n += $1} END {print n + 0}')
echo
grep '^ *SKIP' "$log" | sed 's/^ */  /'
echo "Checks: $((passed + failed + skipped)) in all: $passed passed, $failed failed, $skipped skipped"
[ "$failed" = 0 ]
