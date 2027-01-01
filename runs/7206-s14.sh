#!/usr/bin/env bash
# est_minutes=3
# Linux proof dependencies: Cargo, the project's Python environment, OpenSSL and libfaketime.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="linux-$(uname -m)"
scratch=
receipt() {
    local code=$? result=FAIL
    trap - EXIT
    if [[ -n "$scratch" ]]; then rm -rf -- "$scratch"; fi
    if [[ "$code" == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=7206 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$code" == 0 ]] || exit 1
}
trap receipt EXIT

if [[ -z "${RAGON_NAMES_TEST_FAKETIME:-}" ]]; then
    for library in /usr/lib/*/faketime/libfaketime.so.1 /usr/lib/faketime/libfaketime.so.1; do
        if [[ -r "$library" ]]; then
            export RAGON_NAMES_TEST_FAKETIME="$library"
            break
        fi
    done
fi
if [[ ! -r "${RAGON_NAMES_TEST_FAKETIME:-}" ]]; then
    echo 'Set RAGON_NAMES_TEST_FAKETIME to the path to libfaketime.so.1.'
    exit 1
fi

if [[ -z "${RAGON_NAMES_TEST_BINARY:-}" ]]; then
    scratch=$(mktemp -d)
    # The parent launcher's manifest needs the Codex workspace.
    cp -R ragon-rs/names ragon-rs/node-locator "$scratch/"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$scratch/target}"
    cargo build --manifest-path "$scratch/names/Cargo.toml" --bin ragon-names-service
    export RAGON_NAMES_TEST_BINARY="$(realpath "$CARGO_TARGET_DIR")/debug/ragon-names-service"
fi
if [[ -z "${PYTHON:-}" && -x .venv/bin/python ]]; then
    PYTHON=.venv/bin/python
fi
"${PYTHON:-python3}" -m pytest -q tests/test_certificate_live_reload.py
