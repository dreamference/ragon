#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none
# Requires Node 24, npm and the Python development dependencies.
set -eu
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s)-$(uname -m)
finish() {
    rc=$?
    result=FAIL
    if (( rc == 0 )); then result=PASS; fi
    echo "RUN-RESULT issue=4767 result=$result platform=$platform head=$head needs=none"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
node --experimental-transform-types -e 0
python3 -m pytest -q tests/test_company_login_window.py
for package in ui electron; do
    ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --prefix "desktop/$package" --no-audit --no-fund
done
for package in electron ui; do
    (
        cd "desktop/$package"
        npm run typecheck
        if [[ $package == electron ]]; then
            npm test -- src/company-login.test.ts src/ipc-account.test.ts src/main-router.test.ts
        else
            npm test -- src/account.test.ts src/AppAccountGate.test.tsx
        fi
    )
done
