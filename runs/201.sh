#!/usr/bin/env bash
# est_minutes=3
# The installed watchdog's alert sender and status page, on a Linux or Mac computer that may be thrown
# away. RAGON_BIN names the folder with the built programs. Linux needs podman; a Mac needs sudo.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null || echo "${RAGON_HEAD:-unknown}")
system=$(uname -s)
result=FAIL
bin=${RAGON_BIN:?the folder with the built programs}
if [[ $system == Darwin ]]; then
    sudo python3 scripts/ci/primary_watchdog_mac.py "$bin" alerts && result=PASS
else
    python3 scripts/ci/primary_watchdog_container.py "$bin" alerts_with_all_down && result=PASS
fi
printf 'RUN-RESULT issue=201 result=%s platform=%s-%s head=%s needs=clean-install\n' \
    "$result" "$system" "$(uname -m)" "$head"
[[ $result == PASS ]]
