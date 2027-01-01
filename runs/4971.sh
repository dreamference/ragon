#!/usr/bin/env bash
# Run script of #4971 (timing and hermetic tests): the package's named tests, twenty times in a row
# beside a bounded load. est_minutes=60
# A build host with the pinned submodule, the development Python environment, node and Cargo; no person
# and nothing outside is asked. PYTHON names the interpreter; WORK_DIR keeps a separate export and logs per run.
# ROUNDS (20) is the number of rounds, LOAD (two for each core, at most 32) the number of busy loops
# beside them, LIMIT_S (5400) the time all the rounds may take together.
# On Linux the netbird test passes before its fix too: only Windows shows that one red. The causes of #4351 (the
# phone test, Windows) and #2634 (the job list, macOS) are not known: these rounds watch both, and only a run on
# that system says something of them. The tunnel's test (#2551, #2729) needs sshd; a skipped test is no pass.
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
python=${PYTHON:-.venv/bin/python}
[ -x "$python" ] || python=$(command -v python3)
work=
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
windows_shell=false
case $platform in
    mingw*|msys*|cygwin*) windows_shell=true ;;
esac
rounds=${ROUNDS:-20} limit=${LIMIT_S:-5400}
cores=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo "${NUMBER_OF_PROCESSORS:-1}")
load=${LOAD:-$(( cores * 2 > 32 ? 32 : cores * 2 ))}
result=FAIL
loops=""
finish() {
    for pid in $loops; do kill "$pid" 2>/dev/null; done
    [ -n "${WORK_DIR:-}" ] || [ -z "$work" ] || rm -rf -- "$work"
    echo "RUN-RESULT issue=4971 result=$result platform=$platform head=$(git rev-parse HEAD) needs=none"
    if [ "$result" = PASS ]; then exit 0; fi
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

if [ -n "${WORK_DIR:-}" ]; then
    mkdir -p "$WORK_DIR" && work=$(mktemp -d "$WORK_DIR/run.XXXXXX") || exit 1
else
    work=$(mktemp -d) || exit 1
fi

python_tests=(
    "tests/test_claude_plugin.py::test_the_plugin_check_reads_a_tree_without_git"
    "tests/test_models_spec.py::test_the_override_check_reads_a_tree_without_git"
    "tests/test_phone_page_driver_limits.py"
    "tests/test_remote_tunnel_real_ssh.py"
)
# What has to pass in every round: a line of pytest's report, or a test's name in cargo's.
python_names=(
    "tests/test_claude_plugin.py::test_the_plugin_check_reads_a_tree_without_git"
    "tests/test_models_spec.py::test_the_override_check_reads_a_tree_without_git"
    "tests/test_phone_page_driver_limits.py::test_a_step_of_the_driver_that_never_settles_is_named[step0"
    "tests/test_phone_page_driver_limits.py::test_a_step_of_the_driver_that_never_settles_is_named[step1"
    "tests/test_phone_page_driver_limits.py::test_a_driver_that_never_answers_is_a_failed_step_with_its_name"
    "tests/test_phone_page_driver_limits.py::test_a_driver_that_ended_is_named_with_the_step"
    "tests/test_remote_tunnel_real_ssh.py::test_the_rendered_unit_opens_a_real_reverse_forward_against_a_loopback_sshd"
)
rust_names=(
    "a_node_goes_by_the_installed_service_its_test_names"
    "the_callers_settings_do_not_reach_a_node"
    "a_drills_git_reads_no_ignore_file_of_the_account"
    "elicit::tests::timeout_disconnect_non_user_reviewer_and_call_cancellation_all_deny"
    "destination::tests::a_test_without_a_vpn_never_asks_the_hosts_netbird_client"
    "jobs_in_flight explains a service without node jobs and a failing listing"
    "an_expired_sign_in_handed_over_by_a_browser_is_renewed_for_a_cloud_task"
    "web_login::tests::a_framed_answer_is_usable_while_the_connection_stays_open"
    'stop runs `server stop` for the service and a refusal is an error'
)

if ! $windows_shell; then
    rust_names+=("web_login::tests::an_answer_that_came_whole_counts_though_the_close_is_a_reset")
fi

# The checkout under test, exported into the pinned workspace.
mkdir -p "$work" && kept=$(mktemp -d "$work/rounds.XXXXXX") || exit 1
"$python" - "$work" <<'PY' || { echo "The workspace could not be prepared"; exit 1; }
import shlex
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import RELEASE_PROFILE_OVERRIDES
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder
from dreamference.runner.codex_test_runner import CodexTestRunner

work = Path(sys.argv[1])
export = str(work / "source")
if not (Builder.prepare_source(export) and CodexTestRunner.apply_test_overlay(export)):
    sys.exit("Could not export the pinned workspace")
v8 = Builder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not prepare the workspace's V8 inputs")
# The builder's own release settings: less memory for the link, and its compile cache fits.
settings = {**v8, **RELEASE_PROFILE_OVERRIDES}
lines = [f"export {name}={shlex.quote(str(value))}\n" for name, value in settings.items()]
(work / "cargo-env").write_text("".join(lines))
PY
# shellcheck disable=SC1091
source "$work/cargo-env"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
tests() {
    (cd "$work/source/codex-rs" && cargo test --release --no-fail-fast \
        -p ragon-web-server -p ragon-supervisor -p ragon-browser -p ragon-launcher --lib \
        --test primary_only --test phone --test drills --test node_update_command_host "$@")
}
tests --no-run > "$work/build.log" 2>&1 || { tail -n 40 "$work/build.log"; echo "The tests do not build"; exit 1; }

# The load ends by itself, whatever becomes of this script.
for _ in $(seq "$load"); do
    ( end=$((SECONDS + limit)); while ((SECONDS < end)); do :; done ) > /dev/null 2>&1 &
    loops="$loops $!"
done
echo "$rounds rounds beside $load busy loops on $cores cores"
# limited SECONDS COMMAND...: the command and what it started end at the limit. macOS has no `timeout`.
limited() {
    if ! ${windows_shell:-false} && timeout --version 2> /dev/null | grep -q GNU; then
        timeout -k 10 "$@"
        return
    fi
    "$python" - "$@" <<'PY'
import os
import signal
import subprocess
import sys

windows = os.name == "nt"
child = subprocess.Popen(sys.argv[2:], stdin=subprocess.DEVNULL, start_new_session=not windows)
try:
    code = child.wait(float(sys.argv[1]))
except subprocess.TimeoutExpired:
    if windows:
        try:
            subprocess.run(
                ["taskkill", "/PID", str(child.pid), "/T", "/F"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                timeout=10,
            )
        finally:
            child.kill()
    else:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    child.wait()
    sys.exit(124)
sys.exit(code if code >= 0 else 128 - code)
PY
}
export -f tests
export work
started=$SECONDS done_rounds=0 bad=0
for round in $(seq "$rounds"); do
    left=$((limit - (SECONDS - started)))
    if ((left < 1)); then echo "The time limit of $limit s ended the rounds"; bad=1; break; fi
    log=$kept/$round
    limited "$left" "$python" -m pytest -q -rA -p no:cacheprovider --basetemp "$work/pytest" \
        "${python_tests[@]}" > "$log.python" 2>&1
    python_exit=$?
    left=$((limit - (SECONDS - started)))
    ((left > 0)) || left=1
    limited "$left" bash -c 'tests "$@"' tests -- --exact "${rust_names[@]}" > "$log.rust" 2> "$log.rust-errors"
    rust_exit=$?
    done_rounds=$((done_rounds + 1))
    ((python_exit == 0 && rust_exit == 0)) || bad=1
    echo "round $round: pytest exit $python_exit, cargo exit $rust_exit, $((SECONDS - started)) s so far"
done

passes() { # KIND NAME: the rounds in which the test passed
    local count=0 log
    for log in "$kept"/*."$1"; do
        if [ "$1" = python ]; then awk -v want="PASSED $2" 'index($0, want) == 1 {f = 1} END {exit !f}' "$log"
        else awk -v want="test $2 ... " 'index($0, want) == 1 && / ok$/ {f = 1} END {exit !f}' "$log"; fi && count=$((count + 1))
    done
    echo "$count"
}
report() { # KIND NAME
    local count
    count=$(passes "$1" "$2")
    echo "$count of $rounds: $2"
    [ "$count" = "$rounds" ] || bad=1
}
for name in "${python_names[@]}"; do report python "$name"; done
for name in "${rust_names[@]}"; do report rust "$name"; done
if ((bad == 0 && done_rounds == rounds && rounds > 0)); then result=PASS; fi
