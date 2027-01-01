#!/usr/bin/env bash
# est_minutes=6
# needs=none
# Requires the pinned Codex source, Python 3.11+ and Cargo. The advisor is a loopback fixture.
set -euo pipefail
result=FAIL
head=unknown
fixture=
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    [[ -z "$fixture" ]] || rm -rf -- "$fixture"
    printf 'RUN-RESULT issue=1730 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
trap 'exit 1' ERR

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
fixture=$(mktemp -d)
git archive "$head" ragon-rs | tar -xm -C "$fixture"
crates=$fixture/ragon-rs
cp codex-patches/Cargo.lock "$crates/Cargo.lock"
python3 - codex/codex-rs/Cargo.toml "$crates" <<'PY'
import json
import sys
import tomllib
from pathlib import Path

versions = tomllib.loads(Path(sys.argv[1]).read_text())["workspace"]["dependencies"]
crates = Path(sys.argv[2])
others = sorted(path.parent.name for path in crates.glob("*/Cargo.toml") if path.parent.name != "advise")
with (crates / "Cargo.toml").open("w") as workspace:
    print(f'[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = {json.dumps(others)}\n[workspace.dependencies]', file=workspace)
    for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
        given = versions[name] if isinstance(versions[name], dict) else {"version": versions[name]}
        options = ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items())
        print(f"{name} = {{ {options} }}", file=workspace)
PY

if ! (cd "$crates" && CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 \
    cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test stream_stages a_skip_ends_a_silent_probe) \
    > "$fixture/probe.log" 2>&1; then
    tail -n 25 "$fixture/probe.log"
    exit 1
fi
tail -n 12 "$fixture/probe.log"
grep -q 'test result: ok. 4 passed; 0 failed; 0 ignored' "$fixture/probe.log"
result=PASS
