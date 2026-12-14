#!/usr/bin/env bash
# run-check.sh <command...>: runs one group of checks, shows its output, and appends it to
# .checks.log, which `task checks:summary` counts at the end of `task up`.
set -o pipefail
"$@" 2>&1 | tee -a .checks.log
