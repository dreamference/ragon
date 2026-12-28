#!/usr/bin/env bash
# est_minutes=25 needs=screen platform=mac scope=platform-specific tools=npm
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
# The accounts service needs Python 3.11 or later; the one macOS ships is older.
python_asset=cpython-3.12.12%2B20251120-aarch64-apple-darwin-install_only_stripped.tar.gz
python_sha=9955ac87eff0d561e64920dc46fd8625912d2c2be4a53c66ad80125d6d9fbdb7
python_archive="$fixture/python.tar.gz"
curl --fail --silent --show-error --location --max-time 120 \
    "https://github.com/astral-sh/python-build-standalone/releases/download/20251120/$python_asset" \
    -o "$python_archive" || exit 1
printf '%s  %s\n' "$python_sha" "$python_archive" | shasum -a 256 -c > "$RUN_EVIDENCE/python.sha256" || exit 1
tar -xzf "$python_archive" -C "$fixture" || exit 1
python="$fixture/python/bin/python3"
"$python" -I -c 'import sys, tomllib; print(sys.version)' > "$RUN_EVIDENCE/python.log" 2>&1 || exit 1
"$python" -m venv "$fixture/accounts" || exit 1
"$fixture/accounts/bin/python" -m pip --disable-pip-version-check install argon2-cffi cryptography pyyaml toml requests rich \
    > "$RUN_EVIDENCE/accounts-deps.log" 2>&1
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
