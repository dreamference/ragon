#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,node,npm
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE=5910 RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-5910-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 5910 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs/web
(cd "$fixture/source/desktop/electron" && install_js)
cd "$fixture/source/desktop/ui"
install_js
if [[ -z ${CHROMIUM_EXECUTABLE:-} ]]; then
    ../electron/node_modules/.bin/playwright install chromium
fi
node --test --test-name-pattern '^admin_mode_labels_fit_in_german_and_russian$' src/admin/hosts.e2e.mjs \
    | tee "$RUN_EVIDENCE/test.log"
grep -Fxq 'ℹ pass 1' "$RUN_EVIDENCE/test.log"
finish_run
