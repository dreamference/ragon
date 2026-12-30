#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5597 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
ragon=${RAGON_BIN:-$(command -v ragon)}
mkdir -p "$fixture/home" "$fixture/ragon-home" "$fixture/bin"
cp "$ragon" "$fixture/bin/ragon"
cd "$fixture"
run_doctor() {
    env -i HOME="$fixture/home" CODEX_HOME="$fixture/ragon-home" PATH=/usr/bin:/bin \
        TERM=dumb "$fixture/bin/ragon" doctor "$@"
}
if PATH=/usr/bin:/bin command -v rg >/dev/null 2>&1; then
    printf '%s\n' 'Doctor fixture requires ripgrep to be absent from PATH.'
    exit 1
fi
status=0
output=$(run_doctor --summary 2>&1) || status=$?
printf 'doctor --summary (exit %s)\n%s\n' "$status" "$output"
# The human summary reports the search check status. JSON exposes its fallback text.
[[ $status == 0 && $output == *'Ragon Doctor'* && $output == *'Run ragon doctor without --summary'* ]] || exit 1
[[ $output == *'✓ search '* && $output != *'search command could not be verified'* ]] || exit 1
output=$(run_doctor --json 2>&1) || exit 1
if [[ $output != *'"summary": "no rg: thread search reads the files itself"'* ]]; then
    printf '%s\n' "$output"
    exit 1
fi
finish_run
