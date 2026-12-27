#!/usr/bin/env bash
# est_minutes=25 needs=screen platform=mac scope=platform-specific
# covers: Three steer/access, two restart, and three remote-session cases in the same arm64 package.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4761 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=screen' || exit 1
require_mac_session || exit 1
require_kit || exit 1
RAGON_GATE_APP=$(mac_app) || exit 1
contents=$(dirname "$(dirname "$RAGON_GATE_APP")")
test -x "$contents/Resources/ragon"
test -f "$contents/Resources/app.asar"
codesign --verify --deep --strict "${contents%/Contents}"
sw_vers > "$RUN_EVIDENCE/macos"
(cd "$contents" && shasum -a 256 MacOS/Ragon Resources/ragon Resources/app.asar) > "$RUN_EVIDENCE/package.sha256"

copy_source desktop/electron dreamference
python3 -m venv "$fixture/accounts"
"$fixture/accounts/bin/python" -m pip --disable-pip-version-check install argon2-cffi cryptography pyyaml toml requests rich     > "$RUN_EVIDENCE/accounts-deps.log" 2>&1
export PYTHONPATH="$fixture/source"
export RAGON_E2E_ACCOUNTS_PYTHON="$fixture/accounts/bin/python"
export RAGON_GATE_APP RAGON_REAL_E2E=1
cd "$fixture/source/desktop/electron"
install_js > "$RUN_EVIDENCE/electron-deps.log" 2>&1

specs=(steer-access restart remote-sessions)
counts=(3 2 3)
for index in "${!specs[@]}"; do
    spec=${specs[index]}
    log="$RUN_EVIDENCE/$spec.log"
    node_modules/.bin/playwright test -c e2e/playwright.config.ts "real-app-$spec.e2e.ts" \
        --workers=1 --retries=0 --trace=off --reporter=list --output="$fixture/artifacts" > "$log" 2>&1
    expect_playwright_passes "$log" "${counts[index]}" || exit 1
done
grep -Fq 'Ask for approval: a command writes in the project folder and not outside it' "$RUN_EVIDENCE/steer-access.log" || exit 1
finish_run
