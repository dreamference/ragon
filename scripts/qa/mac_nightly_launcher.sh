#!/usr/bin/env bash
# The nightly macOS build and test of the launcher on a project Mac (docs/dev/ci-runners.md, "The
# launcher's tests on a project Mac"). Runs ON the Mac, started by mac_nightly_launcher_drive.sh on
# the node; no sudo, nothing restarted, never cargo inside codex/ (the export is the build tree).
#
# What it does: updates a clean clone to origin/main, makes the Codex export (the builder's
# prepare_source and the prebuilt V8, as launcher-macos.yml does), then runs the workflow's own
# command, `cargo test --release -p ragon-launcher -p ragon-supervisor`, and the launcher's ignored
# Mac tests (`macos_qa.sh --box-proofs`), under a time limit.
#
# It skips itself (rc 3) when another run is going, or when mac-hold refuses a shared hold because a
# timing hold lives (a speed measurement owns the CPU). The hold is shared: it lets other shared work
# run beside it and is dropped at the time limit.
#
#   MAC_NIGHTLY_DIR      state (default ~/work/mac-nightly): clone/, venv/, logs/, lock/
#   MAC_NIGHTLY_MINUTES  time limit for the whole run (default 180)
#   MAC_NIGHTLY_JOBS     cargo jobs (default 6; the Mac has memory for it, the load stays moderate)
#   MAC_NIGHTLY_REPO     clone URL (default the public repository)
#
# The last line on standard output is always
#   MAC-NIGHTLY-RESULT status=pass|fail|skip commit=<sha8> seconds=<n> log=<path> detail=<text>
# and the exit code is 0 (pass), 1 (fail) or 3 (skip).
set -uo pipefail

DIR="${MAC_NIGHTLY_DIR:-$HOME/work/mac-nightly}"
MINUTES="${MAC_NIGHTLY_MINUTES:-180}"
JOBS="${MAC_NIGHTLY_JOBS:-6}"
REPO="${MAC_NIGHTLY_REPO:-https://github.com/dreamference/ragon.git}"
HOLD="${MAC_HOLD_BIN:-$HOME/bin/mac-hold}"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export TZ=UTC
mkdir -p "$DIR/logs"
STAMP="$(date -u +%Y%m%dT%H%M)"
LOG="$DIR/logs/run-$STAMP.log"
START=$(date +%s)
COMMIT="-"

result() { # status detail
    local secs=$(( $(date +%s) - START ))
    echo "MAC-NIGHTLY-RESULT status=$1 commit=$COMMIT seconds=$secs log=$LOG detail=$2"
}

inner() {
    exec >>"$LOG" 2>&1
    cd "$DIR" || return 2
    if [ -d clone/.git ]; then
        git -C clone fetch -q origin main || { echo "git fetch failed"; return 2; }
    else
        git clone -q --no-checkout "$REPO" clone || { echo "git clone failed"; return 2; }
        git -C clone fetch -q origin main
    fi
    git -C clone checkout -q --force --detach origin/main || return 2
    git -C clone clean -fdq -e codex
    git -C clone submodule update --init --depth 1 codex || { echo "codex submodule failed"; return 2; }
    COMMIT="$(git -C clone rev-parse --short=8 HEAD)"
    echo "commit $COMMIT"

    # The export and V8 (the same two builder calls as the workflow), in the venv's Python 3.12.
    ENVF="$DIR/export-env.sh"
    PYTHONPATH="$DIR/clone" "$DIR/venv/bin/python" - "$ENVF" <<'PY' || { echo "the export failed"; return 2; }
import os, shlex, sys
from dreamference.runner.codex_branded_builder import BUILD_CACHE_DIR as C, CodexBrandedBuilder as B
src = os.path.join(C, "src")
if not B.prepare_source(src):
    raise SystemExit("the export failed")
v8 = B.fetch_rusty_v8(src)
if v8 is None:
    raise SystemExit("the prebuilt V8 failed")
env = dict(v8, RAGON_EXPORT=os.path.join(src, "codex-rs"), CARGO_TARGET_DIR=os.path.join(C, "target"),
           CARGO_PROFILE_RELEASE_DEBUG="none", CARGO_PROFILE_RELEASE_STRIP="debuginfo")
open(sys.argv[1], "w").write("".join(f"export {k}={shlex.quote(v)}\n" for k, v in env.items()))
PY
    # shellcheck disable=SC1090
    . "$ENVF"
    cd "$RAGON_EXPORT" || return 2
    echo "cargo test --release -p ragon-launcher -p ragon-supervisor -j $JOBS in $RAGON_EXPORT"
    # --no-fail-fast: every failing test is listed, not only the first binary's.
    nice -n 10 cargo test --release -p ragon-launcher -p ragon-supervisor -j "$JOBS" --no-fail-fast
    local tests=$?
    # Then the ignored tests that read the real Mac, by pinned name; a red suite does not hide them.
    # The venv's Python first: the system's is 3.9.
    PATH="$DIR/venv/bin:$PATH" CARGO_BUILD_JOBS="$JOBS" nice -n 10 bash "$DIR/clone/scripts/qa/macos_qa.sh" --box-proofs "$RAGON_EXPORT" || return 1
    return "$tests"
}

case "${1:-}" in
    --inner)
        inner
        irc=$?
        echo "INNER-RC=$irc" >>"$LOG"
        exit 0
        ;;
esac

# One run at a time: a lock directory with the pid; a dead pid's lock is taken over.
LOCK="$DIR/lock"
if ! mkdir "$LOCK" 2>/dev/null; then
    sleep 2   # the owner writes its pid just after mkdir
    if kill -0 "$(cat "$LOCK/pid" 2>/dev/null)" 2>/dev/null; then
        result skip "a previous run is still going (pid $(cat "$LOCK/pid"))"
        exit 3
    fi
    rm -rf "$LOCK"
    mkdir "$LOCK" || { result skip "lock busy"; exit 3; }
fi
echo $$ > "$LOCK/pid"
trap 'rm -rf "$LOCK"' EXIT

# A shared mac-hold: refused (rc 75) while a timing hold lives. The hold kills the command at expiry (rc 124).
if [ -x "$HOLD" ]; then
    "$HOLD" run shared mac-nightly-launcher "$MINUTES" -- bash "$0" --inner >"$LOG.hold" 2>&1
    hrc=$?
    if [ $hrc -eq 75 ]; then
        result skip "the Mac holds a timing hold (mac-hold refused a shared one)"
        exit 3
    fi
    if [ $hrc -eq 124 ]; then
        result fail "time limit of $MINUTES minutes reached"
        exit 1
    fi
else
    # No mac-hold on this Mac: stock macOS has no timeout(1); use coreutils' when installed, else no limit.
    TO="$(command -v timeout || command -v gtimeout || true)"
    ${TO:+$TO $((MINUTES * 60))} bash "$0" --inner >/dev/null 2>&1
fi
[ -s "$LOG" ] || { result skip "no log was written"; exit 3; }
COMMIT="$(grep -m1 '^commit ' "$LOG" | cut -d' ' -f2)"; COMMIT="${COMMIT:--}"

irc="$(grep -a -m1 '^INNER-RC=' "$LOG" | cut -d= -f2)"
# The box proofs' own last line is asked for: a macos_qa.sh from before --box-proofs ignores the option,
# runs the old Mac's daily checks instead and exits 0.
proved=1
grep -a -q '^box proofs (mac): all passed$' "$LOG" || proved=0
if [ "${irc:-}" = "0" ] && [ "$proved" = 1 ] && ! grep -a -q '^test result: FAILED' "$LOG" && grep -a -q '^test result: ok' "$LOG"; then
    passed=$(grep -a '^test result: ok' "$LOG" | sed -E 's/.* ([0-9]+) passed.*/\1/' | paste -sd+ - | bc)
    result pass "$passed tests passed"
    exit 0
fi
# The first thing that failed: a test, else a compile error, else the step that stopped.
first="$(grep -a -m1 -E '^test .* \.\.\. FAILED' "$LOG" | sed -E 's/^test (.*) \.\.\. FAILED/\1/')"
[ -n "$first" ] && first="test $first"
[ -z "$first" ] && first="$(grep -a -m1 -E '^error(\[E[0-9]+\])?:' "$LOG" | cut -c1-160)"
[ -z "$first" ] && first="$(grep -a -m1 -E 'git .* failed|export failed|V8 failed|submodule failed' "$LOG" | cut -c1-120)"
[ -z "$first" ] && [ "${irc:-}" = "0" ] && [ "$proved" = 0 ] && first="the box proofs did not run"
[ -z "$first" ] && first="rc ${irc:-?}, see the log"
result fail "$first"
exit 1
