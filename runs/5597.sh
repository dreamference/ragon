#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5597 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if [[ -n ${RAGON_BIN:-} && -z ${RUN_KIT:-} ]]; then
    ragon=$RAGON_BIN
else
    require_kit || exit 1
    ragon=$RUN_KIT/bin/ragon
    [[ -x $ragon ]] || ragon=$RUN_KIT/ragon
fi
[[ -x $ragon ]] || { printf 'No executable ragon launcher found\n' >&2; exit 1; }
mkdir -p "$fixture/home" "$fixture/ragon-home" "$fixture/bin"
cp "$ragon" "$fixture/bin/ragon"
cd "$fixture"
run_doctor() {
    env -i HOME="$fixture/home" CODEX_HOME="$fixture/ragon-home" PATH=/usr/bin:/bin \
        LANG=en_US.UTF-8 TERM=xterm-256color "$fixture/bin/ragon" doctor "$@"
}
if PATH=/usr/bin:/bin command -v rg >/dev/null 2>&1; then
    printf '%s\n' 'Doctor fixture requires ripgrep to be absent from PATH.'
    exit 1
fi
status=0
output=$(run_doctor --no-color --summary 2>&1) || status=$?
printf 'doctor --summary (exit %s)\n%s\n' "$status" "$output"
# The human summary reports the search check status. JSON exposes its fallback text.
[[ $status == 0 && $output == *'Ragon Doctor'* && $output == *'Run ragon doctor without --summary'* ]] || exit 1
[[ $output == *'✓ search '* && $output != *'search command could not be verified'* && $output != *'Codex Doctor'* ]] || exit 1
detail_output=$(run_doctor --no-color 2>&1) || exit 1
[[ $detail_output == *'Ragon Doctor'* && $detail_output == *'✓ search '* && $detail_output != *'Install ripgrep or repair the bundled Codex package.'* ]] || exit 1
output=$(run_doctor --json 2>&1) || exit 1
if [[ $output != *'"summary": "no rg: thread search reads the files itself"'* ]]; then
    printf '%s\n' "$output"
    exit 1
fi
finish_run
