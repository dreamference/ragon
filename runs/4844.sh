#!/usr/bin/env bash
# est_minutes=6 needs=two-nodes,model,gpu platform=spark scope=platform-specific
# Native receipt: the booked pair must be set up and the candidate launcher on PATH (or RUN_RAGON).
# --fixture: unattended HTTP regressions without a Spark pair. Needs a pinned Codex checkout,
# cargo and a Python environment with the test dependencies.
set -u
cd "$(dirname "$0")/.." || exit 1
head=${RUN_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
result=FAIL
status=1
needs=two-nodes,model,gpu
platform=${RUN_PLATFORM:-spark}

cold_pair() {
    [[ $platform == spark && $(uname -m) == aarch64 ]] || return 1
    [[ $(git rev-parse HEAD) == "$head" ]] || return 1
    printf '[features]\nadvisor_time_limit = true\nadvisor_stream = true\n' > "$fixture/config.toml"
    local started=$SECONDS
    if ! DREAMFERENCE_CONFIG_PATH="$fixture/config.toml" timeout 280 "${RUN_RAGON:-ragon}" advise \
        "Name one risk of a global lock." > "$fixture/advice" 2> "$fixture/status"; then
        echo 'The cold consult failed.'
        return 1
    fi
    printf 'Cold consult completed in %s s.\n' "$((SECONDS - started))"
    grep -Fxq 'The advisor is loading its model (at most 180 s).' "$fixture/status" &&
        grep -q '[^[:space:]]' "$fixture/advice"
}

python_part() {
    local log=$fixture/python.log
    python -m pytest -q -rs -p no:cacheprovider tests/test_advisor_load_state.py \
        tests/test_front_door_advisor.py::test_load_probe_finds_the_admitted_consult_on_the_second_advisor > "$log" 2>&1
    local rc=$?
    tail -n 8 "$log"
    [[ $rc == 0 ]] && grep -Eq '^4 passed' "$log"
}

rust_part() {
    # The crate needs its neighbours and the versions of the Codex workspace, not the launcher.
    local log=$fixture/rust.log crates=$fixture/tree/ragon-rs name
    mkdir "$fixture/tree" && cp -R ragon-rs "$crates" && rm -rf "$crates/target" || return 1
    cp codex-patches/Cargo.lock "$crates/Cargo.lock" || return 1
    python - "$crates" codex/codex-rs/Cargo.toml > "$fixture/Cargo.toml" <<'PY' || return 1
import json
import sys
import tomllib
from pathlib import Path

crates = Path(sys.argv[1])
versions = tomllib.loads(Path(sys.argv[2]).read_text())["workspace"]["dependencies"]
others = sorted(each.parent.name for each in crates.glob("*/Cargo.toml") if each.parent.name != "advise")
print(f'[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = {json.dumps(others)}\n[workspace.dependencies]')
for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
    given = versions[name] if isinstance(versions[name], dict) else {"version": versions[name]}
    print(f"{name} = {{ " + ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items()) + " }")
PY
    mv "$fixture/Cargo.toml" "$crates/Cargo.toml"
    (cd "$crates" && CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" CARGO_INCREMENTAL=0 \
        cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test stream_stages -- \
        the_time_to_answer_starts_once a_load_that_outlasts an_answer_that_outlasts an_overlapping_consults) > "$log" 2>&1
    local rc=$?
    grep -E '^(error|test )|panicked' "$log" | head -n 12
    tail -n 6 "$log"
    [[ $rc == 0 ]] || return 1
    for name in the_time_to_answer_starts_once_the_pair_has_loaded a_load_that_outlasts_its_limit_ends_the_question \
        an_answer_that_outlasts_its_limit_after_the_load_ends_the_question \
        an_overlapping_consults_load_cannot_start_this_streams_answer_clock \
        an_overlapping_consults_load_cannot_start_this_completion_answer_clock; do
        grep -Eq "^test $name \.\.\. ok$" "$log" || { echo "did not pass: $name"; return 1; }
    done
}

if [[ ${1:-} == --fixture ]]; then
    needs=none
    platform=${RUN_PLATFORM:-linux}
    failed=0
    for part in python rust; do
        if "${part}_part"; then echo "$part: passed"; else echo "$part: FAILED"; failed=1; fi
    done
    if [[ $failed == 0 ]]; then
        result=PASS
        status=0
    fi
elif [[ $# == 0 ]] && cold_pair; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=4844 result=%s platform=%s head=%s needs=%s\n' \
    "$result" "$platform" "$head" "$needs"
exit "$status"
