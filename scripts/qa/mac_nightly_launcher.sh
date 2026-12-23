#!/usr/bin/env bash
# The nightly macOS build and test of the launcher on a project Mac (docs/dev/ci-runners.md, "The
# launcher's tests on a project Mac"). Runs ON the Mac, started by mac_nightly_launcher_drive.sh on
# the node; no sudo, nothing restarted, never cargo inside codex/ (the export is the build tree).
#
# What it does: updates a clean clone to origin/main, makes the Codex export (the builder's
# prepare_source and the prebuilt V8, as launcher-macos.yml does), then runs the workflow's own
# command, `cargo test --release -p ragon-launcher -p ragon-supervisor`, and the launcher's ignored
# Mac tests (`macos_qa.sh --box-proofs`), under a time limit. Then it builds every target of the newest
# engine line (`next/*` of ragon-engine) with Metal: no other automatic run compiles the engine's test
# targets on a Mac. A missing library is a failure with its name: CMake would leave its targets out.
#
# It skips itself (rc 3) when another run is going, or when mac-hold refuses a shared hold because a
# timing hold lives (a speed measurement owns the CPU). The hold is shared: it lets other shared work
# run beside it. At the time limit the build is stopped first, then the hold is dropped.
#
#   MAC_NIGHTLY_DIR      state (default ~/work/mac-nightly): clone/, venv/, logs/, lock/
#   MAC_NIGHTLY_MINUTES  time limit for the whole run (default 180)
#   MAC_NIGHTLY_JOBS     cargo jobs (default 6; the Mac has memory for it, the load stays moderate)
#   MAC_NIGHTLY_REPO     clone URL (default the public repository)
#   MAC_NIGHTLY_ENGINE_REPO  the engine's clone URL (default the public repository)
#
# The last line on standard output is always
#   MAC-NIGHTLY-RESULT status=pass|fail|skip commit=<sha8> seconds=<n> log=<path> detail=<text>
# and the exit code is 0 (pass), 1 (fail) or 3 (skip).
set -uo pipefail

DIR="${MAC_NIGHTLY_DIR:-$HOME/work/mac-nightly}"
MINUTES="${MAC_NIGHTLY_MINUTES:-180}"
JOBS="${MAC_NIGHTLY_JOBS:-6}"
REPO="${MAC_NIGHTLY_REPO:-https://github.com/dreamference/ragon.git}"
ENGINE_REPO="${MAC_NIGHTLY_ENGINE_REPO:-https://github.com/dreamference/ragon-engine.git}"
HOLD="${MAC_HOLD_BIN:-$HOME/bin/mac-hold}"
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export TZ=UTC
mkdir -p "$DIR/logs"
# The run's own log: a retry in the same minute must not read an earlier run's results. Only the part that
# works under the hold is told the name; a run never takes one from its environment.
if [ "${1:-}" = --inner ]; then
    STAMP="${MAC_NIGHTLY_STAMP:?the run that started this names its log}"
else
    STAMP="$(date -u +%Y%m%dT%H%M%S)-$$"
fi
LOG="$DIR/logs/run-$STAMP.log"
START=$(date +%s)
COMMIT="-"

result() { # status detail
    local secs=$(( $(date +%s) - START ))
    echo "MAC-NIGHTLY-RESULT status=$1 commit=$COMMIT seconds=$secs log=$LOG detail=$2"
}

inner() {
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

# Every target of the newest engine line. Its last line is "engine ok: ..." or "engine failed: ...".
engine() {
    local line="next/*" build="$DIR/engine-build" out="$DIR/logs/engine-$STAMP.log" prefixes="" name path targets programs
    bad() { echo "engine failed: $line: $1"; return 1; }
    cd "$DIR" || return 1
    PATH="$PATH:/opt/homebrew/bin"
    line="$(git ls-remote --heads "$ENGINE_REPO" 'refs/heads/next/*' | sed 's#.*refs/heads/##' | sort -V | tail -1)"
    [ -n "$line" ] || { line="next/*"; bad "no such branch could be read"; return 1; }
    [ -d engine/.git ] || git clone -q --no-checkout "$ENGINE_REPO" engine || { bad "git clone failed"; return 1; }
    # From the repository that was just asked, not from the clone's own origin.
    git -C engine fetch -q "$ENGINE_REPO" "refs/heads/$line" && git -C engine checkout -q --force --detach FETCH_HEAD \
        && git -C engine clean -fdqx || { bad "git fetch failed"; return 1; }
    line="$line $(git -C engine rev-parse --short=8 HEAD)"
    for name in cmake ninja pkg-config; do
        command -v "$name" >/dev/null || { bad "$name is not installed"; return 1; }
    done
    for name in openssl@3 nlohmann-json pcre2 icu4c; do
        path="$(brew --prefix --installed "$name" 2>/dev/null)" || { bad "the library $name is not installed"; return 1; }
        prefixes="$prefixes;$path"
    done
    # REQUIRE_FIND_PACKAGE: the engine asks for these two quietly and drops the link's targets without them.
    rm -rf "$build"
    if ! cmake -S engine -B "$build" -G Ninja -DRAGON_BACKEND=metal -DCMAKE_BUILD_TYPE=Release \
        "-DCMAKE_PREFIX_PATH=${prefixes#;}" "-DPython3_EXECUTABLE=$DIR/venv/bin/python" \
        -DCMAKE_REQUIRE_FIND_PACKAGE_OpenSSL=ON -DCMAKE_REQUIRE_FIND_PACKAGE_Python3=ON >"$out" 2>&1; then
        tail -n 40 "$out"
        bad "$(grep -m1 -E 'Could NOT find|no XGrammar' "$out" | cut -c1-160 | grep . || echo "cmake could not configure it")"
        return 1
    fi
    # Programs that a test starts, also the ones the engine leaves out of its default build.
    ninja -C "$build" -t targets all | sed -n 's/^\([A-Za-z0-9_-]*\): .*/\1/p' >"$build/program-names"
    programs=$(grep -oE "$build/[A-Za-z0-9_-]+" "$build/CTestTestfile.cmake" | sed 's#.*/##' | sort -u \
        | grep -xF -f "$build/program-names")
    [ -n "$programs" ] || { bad "its test list names no program"; return 1; }
    # -k 0: every target that does not build is listed, not only the first.
    # shellcheck disable=SC2086
    if ! nice -n 10 cmake --build "$build" -j "$JOBS" --target all $programs -- -k 0 >>"$out" 2>&1; then
        grep -E '^FAILED|error:|ld: symbol|Undefined' "$out" | head -n 60
        bad "$(grep -m1 -E 'error:' "$out" | sed "s#$DIR/engine/##" | cut -c1-160 | grep . || echo "the build failed, see $out")"
        return 1
    fi
    for name in ragon-link-tests $programs; do
        [ -x "$build/$name" ] || { bad "the build left out $name"; return 1; }
    done
    targets="$(find "$build" -maxdepth 1 -type f -perm -100 | wc -l | tr -d ' ')"
    rm -rf "$build"
    echo "engine ok: $line, $targets programs built"
}

# Ends the build's process group and returns once it is empty. A compiler started after the first signal is
# in the group too, so it cannot be missed.
stop_build() {
    trap '' TERM
    local i
    kill -TERM -- "-$BUILD" 2>/dev/null
    for i in 1 2 3 4 5 6 7 8 9 10; do
        kill -0 -- "-$BUILD" 2>/dev/null || return 0
        sleep 0.5
    done
    while kill -KILL -- "-$BUILD" 2>/dev/null; do sleep 0.2; done
}

# Under the hold. The time limit is kept here and not by the hold, which would stop only this shell.
if [ "${1:-}" = --inner ]; then
    set -m   # a process group of its own for the build
    {
        inner
        irc=$?
        # The engine's build runs after a red launcher too: neither hides the other.
        engine
        echo "INNER-RC=$irc"
    } </dev/null >>"$LOG" 2>&1 &
    BUILD=$!
    set +m
    trap 'stop_build; exit 143' TERM
    while kill -0 "$BUILD" 2>/dev/null; do
        if [ $(( $(date +%s) - START )) -ge $((MINUTES * 60)) ]; then
            stop_build
            exit 124
        fi
        sleep 1
    done
    stop_build   # nothing the build left behind outlives the hold
    exit 0
fi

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

# By hand: the engine's half alone, on standard output. It uses the night's checkout, so it takes the same lock.
if [ "${1:-}" = --engine ]; then
    engine
    exit
fi

# A shared mac-hold: refused (rc 75) while a timing hold lives. It is taken for ten minutes more than the time
# limit, so it cannot end while the build is being stopped (rc 124).
export MAC_NIGHTLY_STAMP="$STAMP"
if [ -x "$HOLD" ]; then
    "$HOLD" run shared mac-nightly-launcher "$((MINUTES + 10))" -- bash "$0" --inner >"$LOG.hold" 2>&1
    hrc=$?
    if [ $hrc -eq 75 ]; then
        result skip "the Mac holds a timing hold (mac-hold refused a shared one)"
        exit 3
    fi
else
    bash "$0" --inner >/dev/null 2>&1
    hrc=$?
fi
if [ $hrc -eq 124 ]; then
    result fail "time limit of $MINUTES minutes reached"
    exit 1
fi
[ -s "$LOG" ] || { result skip "no log was written"; exit 3; }
COMMIT="$(grep -m1 '^commit ' "$LOG" | cut -d' ' -f2)"; COMMIT="${COMMIT:--}"

irc="$(grep -a -m1 '^INNER-RC=' "$LOG" | cut -d= -f2)"
# The box proofs' own last line is asked for: a macos_qa.sh from before --box-proofs ignores the option,
# runs the old Mac's daily checks instead and exits 0.
proved=1
grep -a -q '^box proofs (mac): all passed$' "$LOG" || proved=0
engine="$(grep -a -E '^engine (ok|failed): ' "$LOG" | tail -1)"
[ -n "$engine" ] || engine="engine failed: its build did not run"
if [ "${irc:-}" = "0" ] && [ "$proved" = 1 ] && ! grep -a -q '^test result: FAILED' "$LOG" && grep -a -q '^test result: ok' "$LOG"; then
    passed=$(grep -a '^test result: ok' "$LOG" | sed -E 's/.* ([0-9]+) passed.*/\1/' | paste -sd+ - | bc)
    if [ "${engine#engine ok: }" != "$engine" ]; then
        result pass "$passed tests passed, engine ${engine#engine ok: }"
        exit 0
    fi
    result fail "$engine"
    exit 1
fi
# The first thing that failed: a test, else a compile error, else the step that stopped.
first="$(grep -a -m1 -E '^test .* \.\.\. FAILED' "$LOG" | sed -E 's/^test (.*) \.\.\. FAILED/\1/')"
[ -n "$first" ] && first="test $first"
[ -z "$first" ] && first="$(grep -a -m1 -E '^error(\[E[0-9]+\])?:' "$LOG" | cut -c1-160)"
[ -z "$first" ] && first="$(grep -a -m1 -E 'git .* failed|export failed|V8 failed|submodule failed' "$LOG" | cut -c1-120)"
[ -z "$first" ] && [ "${irc:-}" = "0" ] && [ "$proved" = 0 ] && first="the box proofs did not run"
[ -z "$first" ] && first="rc ${irc:-?}, see the log"
[ "${engine#engine failed: }" != "$engine" ] && first="$first; $engine"
result fail "$first"
exit 1
