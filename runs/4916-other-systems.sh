#!/usr/bin/env bash
# est_minutes=20
# needs=none
# platform=macos,windows
# scope=platform-specific: macos, windows (Git Bash)
# kit=none
# The advisor's tests on a Mac and on Windows (#1855), which Linux cannot show: they pass there or are skipped with a
# reason, and no advisor process of theirs is left. Needs python with the test requirements.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
result=FAIL
status=1
log=$fixture/python.log

fronts() { # The advisor fronts that run on this machine, by process id.
    case $(uname -s) in
        Darwin) ps -axo pid=,command= | awk '/dreamference\.advisor\.http_server/ && !/awk/ {print $1}' ;;
        *) powershell.exe -NoProfile -Command "Get-CimInstance Win32_Process | Where-Object { \$_.Name -like 'python*' -and \$_.CommandLine -like '*dreamference.advisor.http_server*' } | ForEach-Object ProcessId" | tr -d '\r' ;;
    esac | sort
}

tests=(tests/test_advisor_command.py)
case $(uname -s) in
    Darwin) tests+=(tests/test_advisor_real.py tests/test_advisor_two_boxes.py tests/test_advisor_shipped.py) ;;
    MINGW* | MSYS*) tests+=(-k "mac_ or native_server or help_of_the_advisor") ;;
    *) echo "This run is for a Mac or for Windows; runs/4916.sh is the one for Linux."; tests=() ;;
esac
if (( ${#tests[@]} )); then
    fronts > "$fixture/before"
    python -m pytest -q -rs -p no:cacheprovider "${tests[@]}" > "$log" 2>&1
    rc=$?
    grep -E '^(FAILED|ERROR)' "$log" | head -n 20
    tail -n 12 "$log"
    fronts > "$fixture/after"
    left=$(comm -13 "$fixture/before" "$fixture/after")
    if [[ -n $left ]]; then echo "advisor processes that the tests left: $left"; fi
    if [[ $rc == 0 && -z $left ]] && grep -Eq '[0-9]+ passed' "$log"; then
        result=PASS
        status=0
    fi
fi
printf 'RUN-RESULT issue=4916 result=%s platform=%s head=%s needs=none\n' \
    "$result" "${RUN_PLATFORM:-$(uname -s)}" "$head"
exit "$status"
