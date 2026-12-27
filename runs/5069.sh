#!/usr/bin/env bash
# Tracker #5069: the Cline, Continue and OpenHands runners are gone. Drives the real `ragon-admin`
# entry point with a throwaway HOME: each name is refused as --agent, and a saved config or
# environment value naming one says so once, without a traceback, and leaves the other program's
# settings alone. PYTHON names an interpreter with Ragon's dependencies (default: .venv, python3).
# est_minutes=1
set -u
root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-$root/.venv/bin/python}
[ -x "$python" ] || python=python3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/home/.continue" "$work/project"
echo mine > "$work/home/.continue/config.json"
echo mine > "$work/project/.clinerules"
cd "$work/project" || exit 1

failed=0
fail() { echo "FAIL: $1"; failed=1; }
admin() { # [NAME=VALUE ...] -- ARGS...
    local set=()
    while [ "$1" != -- ]; do set+=("$1"); shift; done
    shift
    env -u DREAMFERENCE_AGENT -u DREAMFERENCE_RUNNER HOME="$work/home" PYTHONPATH="$root" "${set[@]}" \
        "$python" -c 'from dreamference.cli import main; main()' "$@" >"$work/out" 2>"$work/err"
}
notices() { grep -c 'runner was removed in Ragon 0.9.13' "$work/err"; }

for name in cline continue openhands; do
    admin -- --agent "$name" model list
    [ $? = 2 ] && [ "$(notices)" = 1 ] || fail "--agent $name was not refused with the notice"
    admin DREAMFERENCE_AGENT="$name" -- model list
    [ $? = 0 ] && [ "$(notices)" = 1 ] || fail "DREAMFERENCE_AGENT=$name did not say so once and go on"
    grep -q Traceback "$work/err" && fail "DREAMFERENCE_AGENT=$name printed a traceback"
    echo "agent_runner = \"$name\"" > "$work/$name.toml"
    admin -- --config "$work/$name.toml" model list
    [ $? = 0 ] && [ "$(notices)" = 1 ] || fail "a config naming $name did not say so once and go on"
    grep -q Traceback "$work/err" && fail "a config naming $name printed a traceback"
done
admin -- model list
[ $? = 0 ] && [ "$(notices)" = 0 ] || fail "the default choice says something or fails"
[ "$(cat "$work/home/.continue/config.json" "$work/project/.clinerules")" = $'mine\nmine' ] ||
    fail "another program's settings changed"

result=PASS
[ "$failed" = 0 ] || result=FAIL
echo "RUN-RESULT issue=5069 result=$result platform=$(uname -s)-$(uname -m) head=$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown) needs=none"
exit "$failed"
