#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none tools=node
# A visible phone connected to another computer cannot consume this computer's push.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-6084}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-6084-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 6084 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/web/static/{phone.js,phone-sw.js,phone.html} \
    ragon-rs/web/tests/phone_page.mjs ragon-rs/web/vectors
node "$fixture/source/ragon-rs/web/tests/phone_page.mjs" \
    "$fixture/source/ragon-rs/web/static/phone.js" > "$RUN_EVIDENCE/phone_page.log" 2>&1 ||
    { tail -n 25 "$RUN_EVIDENCE/phone_page.log"; exit 1; }
finish_run
