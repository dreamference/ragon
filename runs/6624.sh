#!/usr/bin/env bash
# est_minutes=1 needs=none platform=windows scope=platform-specific
# Run in Windows Git Bash or WSL with one eligible connected hardware adapter.
set -eu
result=FAIL
head=unknown
finish() {
    printf 'RUN-RESULT issue=6624 result=%s platform=windows head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
root=$(cd -- "$(dirname -- "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD)}
[[ $head =~ ^[0-9a-f]{40}$ ]]
setup_script="$root/ragon-rs/supervisor/src/network_setup_windows.ps1"
if command -v cygpath >/dev/null; then
    export RAGON_6624_SETUP_SCRIPT=$(cygpath -w "$setup_script")
else
    export RAGON_6624_SETUP_SCRIPT=$(wslpath -w "$setup_script")
fi
powershell.exe -NoProfile -NonInteractive -Command \
    '& ([scriptblock]::Create([Console]::In.ReadToEnd())) -SetupScript $env:RAGON_6624_SETUP_SCRIPT -RequirePass' \
    < "$root/runs/6624.ps1"
result=PASS
