#!/usr/bin/env bash
# est_minutes=3 needs=clean-install platform=mac scope=platform-specific
# The installed watchdog's alert sender and status page, on a Mac that may be thrown away, with sudo.
# RAGON_BIN names the folder with the built programs.
set -u
cd "$(dirname "$0")/.." || exit 1
head=${RAGON_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}
system=$(uname -s)
result=FAIL
bin=${RAGON_BIN:?the folder with the built programs}
sudo python3 scripts/ci/primary_watchdog_mac.py "$bin" alerts && result=PASS
printf 'RUN-RESULT issue=201 result=%s platform=%s-%s head=%s needs=clean-install\n' \
    "$result" "$system" "$(uname -m)" "$head"
[[ $result == PASS ]]
