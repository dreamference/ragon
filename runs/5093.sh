#!/usr/bin/env bash
# est_minutes=6
# needs=none
# Check the advisor crate's setup test target with Clippy, using the pinned workspace dependencies.

advisor_check() {
    # Strict expected failure for bug #5093. A different failure or a clean run fails this check.
    local diagnostics=cargo-clippy.json status=0
    cargo clippy -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test setup \
        --message-format=json -- -D clippy::ptr_arg > "$diagnostics" || status=$?
    python3 - "$diagnostics" "$status" <<'PY'
import json
import sys
from pathlib import Path

messages = [json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()]
errors = [item["message"] for item in messages
          if item["reason"] == "compiler-message" and item["message"]["level"] == "error"]
for error in errors:
    print(error["rendered"], end="")
assert sys.argv[2] == "101" and len(errors) == 2, "expected exactly two Clippy errors"
assert all(
    (error["code"] or {}).get("code") == "clippy::ptr_arg"
    and any(span["is_primary"] and span["file_name"] == "advise/tests/setup.rs"
            for span in error["spans"])
    for error in errors
), "expected both errors to be ptr_arg in advise/tests/setup.rs"
print("XFAIL bug #5093: two ptr_arg diagnostics in advise/tests/setup.rs")
PY
}

RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
receipt='RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
source "$(dirname "$0")/advisor-crate.bash" 5093
