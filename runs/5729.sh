#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux scope=shared kit=none tools=cargo,node,npm,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5729 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source desktop ragon-rs contracts conformance specs scripts dreamference website/src/languages.json
cd "$fixture/source"
rm ragon-rs/Cargo.toml
export RAGON_REPO_ROOT=$PWD RAGON_WEB_UI_DIST=$PWD/desktop/ui/dist
export RAGON_PLAYWRIGHT_DIR=$PWD/desktop/electron RAGON_BROWSER_TESTS=1
export RAGON_PYTHON=${RAGON_PYTHON:-${RUN_PYTHON:-python3}}
if ! PYTHONPATH=$PWD "$RAGON_PYTHON" -c 'from dreamference.accounts import AccountsService' 2>/dev/null; then
    "$RAGON_PYTHON" -m venv "$fixture/python"
    export RAGON_PYTHON=$fixture/python/bin/python
    "$RAGON_PYTHON" -m pip install 'argon2-cffi>=23.1.0' 'cryptography>=42.0'
fi
(cd desktop/ui && npm ci --ignore-scripts --no-audit --no-fund && npm run build) > "$RUN_EVIDENCE/ui-build.log" 2>&1
(
    cd desktop/electron
    npm ci --ignore-scripts --no-audit --no-fund
    node_modules/.bin/playwright install chromium
) > "$RUN_EVIDENCE/playwright.log" 2>&1
browser=$(cd desktop/electron && node -p 'require("playwright").chromium.executablePath()')
prepare_linux_desktop_runtime "$browser"
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test server --test browser_real safari_ -- --test-threads=1 2> "$RUN_EVIDENCE/cargo-stderr.log" | tee "$RUN_EVIDENCE/safari.log"
for name in safari_socket_policy_names_only_the_requested_authority safari_pdf_worker_is_allowed_without_opening_frames \
    safari_mermaid_draws_without_a_constructable_sheet safari_pdf_worker_sends_ready_under_the_document_policy; do
    grep -Fxq "test $name ... ok" "$RUN_EVIDENCE/safari.log"
done
finish_run
