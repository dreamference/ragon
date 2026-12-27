#!/usr/bin/env bash
# est_minutes=45
# Remote access records that are unreadable or broken: no reader takes one for absent. A Linux build
# host with the pinned submodule, the development Python environment and Cargo; nothing outside is asked.
# PARTS="python rust" runs a part; PYTHON names the interpreter; WORK_DIR keeps the export and the logs.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
python=${PYTHON:-python}
parts=${PARTS:-python rust}
work=${WORK_DIR:-$(mktemp -d)}
finish() {
    local status=$? result=FAIL
    if (( status == 0 )) && [[ " $parts " == *" python "* && " $parts " == *" rust "* ]]; then result=PASS; fi
    if (( status == 0 )) && [[ $result == FAIL ]]; then echo "The part that ran ($parts) is green; the result needs both."; fi
    if [[ -z ${WORK_DIR:-} ]]; then rm -rf -- "$work"; fi
    echo "RUN-RESULT issue=4929 result=$result platform=$platform head=$head needs=none"
    if [[ $result == FAIL ]]; then exit 1; fi
}
trap finish EXIT

if [[ " $parts " == *" python "* ]]; then
    "$python" -m pytest -q -p no:cacheprovider --basetemp "$work/pytest" \
        tests/test_remote_records.py tests/test_remote_hooks.py tests/test_remote_hooks_closure.py \
        tests/test_remote_setup_keeps_hooks.py tests/test_remote_public_setup.py \
        tests/test_remote_public_certificate.py
fi

if [[ " $parts " == *" rust "* ]]; then
    # The checkout under test, exported into the pinned workspace.
    "$python" - "$work" <<'PY'
from pathlib import Path
import shlex
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder
from dreamference.runner.codex_test_runner import CodexTestRunner

work = Path(sys.argv[1])
export = str(work / "source")
if not (Builder.prepare_source(export) and CodexTestRunner.apply_test_overlay(export)):
    sys.exit("Could not export the pinned workspace")
v8 = Builder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not prepare the workspace's V8 inputs")
lines = [f"export {name}={shlex.quote(str(value))}\n" for name, value in v8.items()]
(work / "cargo-env").write_text("".join(lines))
PY
    source "$work/cargo-env"
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
    # One call: the three crates build side by side. Every filter has to match a green test.
    filters=(record_fault tunnel_run setup inventory public_cert overlay node_tls primary::tests node_request)
    (cd "$work/source/codex-rs" && cargo test --release --no-fail-fast --lib \
        -p ragon-remote-node -p ragon-web-server -p ragon-launcher -- "${filters[@]}") 2>&1 | tee "$work/cargo.log"
    for name in "${filters[@]}"; do
        grep -Eq "^test .*$name.* ok$" "$work/cargo.log" || { echo "No green test for $name"; exit 1; }
    done
fi
