#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux scope=shared kit=none tools=pytest,python3
# The signed-release fixtures exercise the shell installer for Linux and macOS.
# The Windows release workflow exercises silent NSIS setup against the running app.
set -u
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=$(git rev-parse HEAD)
result=FAIL
if "${PYTHON:-python3}" -m pytest -q \
    tests/test_release_install.py tests/test_install_ps1.py tests/test_windows_installer.py
then
    result=PASS
fi
printf 'RUN-RESULT issue=5744 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
