#!/usr/bin/env bash
# est_minutes=9 needs=none platform=mac scope=shared
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 4663 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

require_mac_session
: "${RUN_KIT:?}"
RUN_KIT=$(cd "$RUN_KIT" && pwd -P)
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
assert stub.count(start) == stub.count(end) == 1
assert stub.index(start) < stub.index(end)
stub = stub[:stub.index(start)] + '''      if (req.method === "GET" && path === "/ragon/v1/info") {
        console.log("Bare server returned HTTP 404 for /ragon/v1/info");
        res.writeHead(404, { "Content-Type": "application/json" });
        res.end("{}");
''' + stub[stub.index(end):]
path.write_text(stub)
PY

RAGON_REAL_E2E=1 npm run e2e -- 'real-app\.e2e\.ts$' \
    -g 'an Ask turn: the page reaches the real app-server' --workers=1 --retries=0 \
    --output="$fixture/playwright" 2>&1 | tee "$RUN_EVIDENCE/ask.log"
grep -Fq 'Bare server returned HTTP 404 for /ragon/v1/info' "$RUN_EVIDENCE/ask.log"
grep -Eq '^[[:space:]]+1 passed([[:space:]]|$)' "$RUN_EVIDENCE/ask.log"
finish_run
