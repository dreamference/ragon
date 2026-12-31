#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,spark scope=shared kit=none tools=cargo,git
# Remote access records that are unreadable or broken: no reader takes one for absent. A Linux build
# host with the pinned submodule, the development Python environment and Cargo; nothing outside is asked.
# PARTS="python rust" runs a part; PYTHON names the interpreter; WORK_DIR keeps the export and the logs.
set -euo pipefail

root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
cd "$root"
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)}
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
python=${RUN_PYTHON:-${PYTHON:-python3}}
if ! command -v "$python" >/dev/null 2>&1 && [[ ! -x $python ]]; then python=python; fi
parts=${PARTS:-python rust}
work=${WORK_DIR:-$(mktemp -d)}
complete=0
finish() {
    local status=$? result=FAIL
    # A signal (the build queue yields to the GPU) can leave the status 0 with checks still to come.
    if (( status == 0 && !complete )); then status=1; echo "The run was stopped before its end."; fi
    if (( status == 0 )) && [[ " $parts " == *" python "* && " $parts " == *" rust "* ]]; then result=PASS; fi
    if (( status == 0 )) && [[ $result == FAIL ]]; then echo "The part that ran ($parts) is green; the result needs both."; fi
    if [[ -z ${WORK_DIR:-} ]]; then rm -rf -- "$work"; fi
    echo "RUN-RESULT issue=4929 result=$result platform=$platform head=$head needs=none"
    if [[ $result == FAIL ]]; then exit 1; fi
}
trap finish EXIT

if [[ " $parts " == *" python "* ]]; then
    HOME="$work/home" PYTHONPATH="$root" "$python" -m pytest -q -p no:cacheprovider --basetemp "$work/pytest" \
        tests/test_remote_records.py tests/test_remote_hooks.py tests/test_remote_hooks_closure.py \
        tests/test_remote_setup_keeps_hooks.py tests/test_remote_public_setup.py \
        tests/test_remote_public_certificate.py tests/test_remote_access.py \
        -rA > "$work/pytest.log" 2>&1 || { tail -n 200 "$work/pytest.log"; exit 1; }
    tail -n 1 "$work/pytest.log"
    # A renamed test must not leave its fault unproven: each of these has to be there and green.
    for name in \
        test_a_renewal_without_a_hooks_name_judges_the_cleanup_record \
        test_a_switch_with_a_field_of_the_wrong_type_is_unusable \
        test_hooks_off_recovers_a_wrong_field_when_no_name_is_recorded \
        test_a_purge_leaves_its_lock_to_the_command_that_waits_for_it \
        test_what_a_purge_left_outside_the_folder_is_tried_again \
        test_a_relay_command_judges_the_secrets_before_it_changes_the_box; do
        grep -Eq "^PASSED tests/test_remote_records.py::$name(\[|$)" "$work/pytest.log" ||
            { echo "No green test $name"; exit 1; }
    done
    grep -Eq "^PASSED tests/test_remote_hooks.py::test_a_closed_hooks_name_does_not_fail_the_daily_renewal$" \
        "$work/pytest.log" || { echo "No green test of the closed hooks name"; exit 1; }
fi

if [[ " $parts " == *" rust "* ]]; then
    stage_root=$root
    if [[ ! -e "$root/codex/.git" && -f "$root/.gitmodules" ]]; then
        stage_root=$work/repo
        mkdir -p "$stage_root"
        (cd "$root" && tar --exclude=./codex --exclude=node_modules --exclude=target -cf - .) |
            tar -xf - -C "$stage_root"
        chmod -R u+rwX "$stage_root"
        tag=$(PYTHONPATH="$stage_root" "$python" -c \
            'from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG as t; print(t)')
        url=$(git config -f "$stage_root/.gitmodules" submodule.codex.url)
        rm -rf "$stage_root/codex" && git init -q "$stage_root/codex"
        git -C "$stage_root/codex" fetch -q --depth 1 "$url" "refs/tags/$tag"
        git -C "$stage_root/codex" checkout -q --detach FETCH_HEAD
    fi
    # The checkout under test, exported into the pinned workspace.
    (cd "$stage_root" && PYTHONPATH="$stage_root" "$python" - "$work" <<'PY')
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
    filters=(record_fault tunnel_run setup inventory public_cert overlay node_tls primary::tests node_request
        an_overlay_field_of_the_wrong_type_is_said_and_the_certificate_stays_in_place)
    (cd "$work/source/codex-rs" && cargo test -j "${CARGO_BUILD_JOBS:-4}" --release --no-fail-fast --lib \
        -p ragon-remote-node -p ragon-web-server -p ragon-launcher -- "${filters[@]}") 2>&1 | tee "$work/cargo.log"
    for name in "${filters[@]}"; do
        grep -Eq "^test .*$name.* ok$" "$work/cargo.log" || { echo "No green test for $name"; exit 1; }
    done
fi
complete=1
