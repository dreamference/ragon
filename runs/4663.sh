#!/usr/bin/env bash
# est_minutes=9 needs=screen platform=mac scope=shared tools=npm
# covers: Packaged Ask reaches a bare model API after its info 404. Remembered-primary behavior is separate.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4663 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=screen' || exit 1

require_mac_session || exit 1
require_kit || exit 1
export RAGON_GATE_APP
RAGON_GATE_APP=$(mac_app)
unset RAGON_E2E_APP_ARGS
copy_source desktop/electron desktop/shared ragon-rs/web
cd "$fixture/source/desktop/electron"
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"

# Keep the release test's model API and remove the Ragon gate routes from this fixture.
python3 - <<'PY'
from pathlib import Path

path = Path("e2e/real-stub.ts")
stub = path.read_text()
start = '      if (req.method === "GET" && path === "/ragon/v1/version") {\n'
end = '      } else if (req.method === "GET" && path === "/v1/models") {\n'
post = '      } else if (req.method === "POST" && path === "/v1/responses") {\n'
assert stub.count(start) == stub.count(end) == stub.count(post) == 1
assert stub.index(start) < stub.index(end)
stub = stub[:stub.index(start)] + '''      if (req.method === "GET" && path === "/ragon/v1/info") {
        console.log("Bare server returned HTTP 404 for /ragon/v1/info");
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end("{}");
''' + stub[stub.index(end):]
path.write_text(stub.replace(post, post + '        console.log("Bare server received POST /v1/responses");\n'))
PY

FORCE_COLOR=0 RAGON_REAL_E2E=1 npm run e2e -- 'real-app\.e2e\.ts$' \
    -g 'an Ask turn: the page reaches the real app-server' --workers=1 --retries=0 \
    --output="$fixture/playwright" 2>&1 | tee "$RUN_EVIDENCE/ask.log"
awk '
 /Bare server returned HTTP 404 for \/ragon\/v1\/info/ { saw_404 = 1 }
 /Bare server received POST \/v1\/responses/ && saw_404 { saw_post = 1 }
 END { exit !saw_post }
' "$RUN_EVIDENCE/ask.log" || exit 1
expect_playwright_passes "$RUN_EVIDENCE/ask.log" 1 || exit 1
finish_run
