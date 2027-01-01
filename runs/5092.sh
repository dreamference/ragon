#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo,python3
set -u
repo=$(cd "$(dirname "$0")/.." && pwd) || exit 1
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
other=
trap 'if [[ -n $other ]]; then kill "$other"; wait "$other"; fi 2>/dev/null
if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
printf "RUN-RESULT issue=5092 result=%s platform=%s head=%s needs=none\n" "$result" "$platform" "$head"
[[ $result == PASS ]]' EXIT
# Keep the nested telemetry socket path short even in a deeply staged checkout.
fixture=$(mktemp -d /tmp/ragon-5092.XXXXXX) || exit 1
mkdir "$fixture/tmp" || exit 1
# RUN_EXPORT names an export that is already built, for release as the build makes it.
if [[ -n ${RUN_EXPORT:-} ]]; then
    workspace=$RUN_EXPORT/codex-rs
else
    (cd "$repo" && PYTHONPATH=$repo "${PYTHON:-python3}" - "$fixture/export" <<'PYTHON'
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

sys.exit(not CodexBrandedBuilder.prepare_source(sys.argv[1]))
PYTHON
    ) || exit 1
    workspace=$fixture/export/codex-rs
fi
for file in test_home.rs airgapped/src/lib.rs airgapped/tests/support/quiet_folder.rs src/app.rs; do
    cmp "$repo/ragon-rs/$file" "$workspace/ragon/$file" || exit 1
done
launcher=(${RUN_EXPORT:+--release} --manifest-path "$workspace/Cargo.toml" -p ragon-launcher --lib)
airgapped=(--manifest-path "$repo/ragon-rs/airgapped/Cargo.toml" --lib)
# Built before TMPDIR is set: a compiler cache that starts here would keep a folder that goes away.
cargo test "${airgapped[@]}" --no-run -j "${CARGO_BUILD_JOBS:-4}" || exit 1
cargo test "${launcher[@]}" --no-run -j "${CARGO_BUILD_JOBS:-4}" || exit 1
export TMPDIR=$fixture/tmp
# Runs one test of a crate by its whole name: run NAME CARGO-ARGUMENT...
run() {
    local name=$1 log=$fixture/run.log
    shift
    cargo test "$@" -j "${CARGO_BUILD_JOBS:-4}" -- --exact "$name" > "$log" 2>&1
    local code=$?
    tail -n 25 "$log"
    # A name that matches no test passes too: this one has to have run.
    [[ $code == 0 ]] && grep -Fxq "test $name ... ok" "$log"
}
all() {
    for name in \
        tests::an_ordinary_session_is_open_where_every_file_has_a_name \
        tests::a_busy_program_that_cannot_work_ends_the_test \
        tests::a_test_that_fails_beside_a_busy_program_ends \
        tests::a_busy_temporary_folder_keeps_no_probe_from_its_look; do
        run "$name" "${airgapped[@]}" || return 1
    done
    for name in \
        app::tests::desktop_installer_fresh_install_from_the_primary_opens_the_project \
        app::tests::desktop_installer_refused_after_the_search_keeps_its_one_search \
        app::tests::a_busy_temporary_folder_keeps_no_app_from_its_installer; do
        run "$name" "${launcher[@]}" || return 1
    done
}
all || exit 1
# Another program that makes and removes a folder in the temporary folder, and never pauses.
"${PYTHON:-python3}" - "$TMPDIR/other" <<'PYTHON' &
import os
import sys

while True:
    os.mkdir(sys.argv[1])
    os.rmdir(sys.argv[1])
PYTHON
other=$!
for round in {1..3}; do
    all || { echo "round $round beside the busy program failed"; exit 1; }
    kill -0 "$other" || { echo "the other program ended"; exit 1; }
done
result=PASS
