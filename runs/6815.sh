#!/usr/bin/env bash
# est_minutes=6 needs=none
set -eu

head=${RUN_HEAD:-unknown}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
log=
venv=
receipt() {
    local rc=$? result=FAIL
    if [ -n "$log" ]; then rm -f "$log" || rc=1; fi
    if [ -n "$venv" ]; then rm -rf "$venv" || rc=1; fi
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6815 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
log=$(mktemp)
cd "$repo/ragon-code-rs"
if cargo test --release --locked -j "${CARGO_BUILD_JOBS:-6}" --test index -- \
    index_wait_exits_unsuccessfully_when_the_graph_publisher_fails --exact >"$log" 2>&1 &&
    grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored' "$log"; then
    tail -n 6 "$log"
else
    tail -n 30 "$log"
    exit 1
fi

# The Night Shift reads that exit status and must still report the units that were refreshed.
cd "$repo"
export PYTHONDONTWRITEBYTECODE=1
python=${RUN_PYTHON:-python3}
if ! "$python" -c 'import pytest, requests, yaml, toml, rich, argon2, cryptography, numpy' >/dev/null 2>&1; then
    venv=$(mktemp -d)
    "$python" -m venv "$venv"
    python=$venv/bin/python3
    "$python" -m pip install -q --no-input --disable-pip-version-check \
        pytest requests pyyaml toml rich argon2-cffi cryptography numpy
fi
"$python" -m pytest -q -p no:cacheprovider \
    tests/test_night_shift_index.py::test_refresh_with_a_failed_unit_keeps_the_summary
