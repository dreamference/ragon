#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5594 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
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
run_ragon() {
    env -i HOME="$fixture/home" CODEX_HOME="$fixture/ragon-home" PATH=/usr/bin:/bin \
        "$fixture/bin/ragon" "$@"
}
cd "$fixture"
failed=0
for subcommand in node airgapped threads uninstall server audit browser; do
    for flag in --help -h; do
        status=0
        output=$(run_ragon "$subcommand" "$flag" 2>"$fixture/stderr") || status=$?
        printf '%s %s (exit %s)\n%s\n' "$subcommand" "$flag" "$status" "$output"
        cat "$fixture/stderr"
        if [[ $status != 0 || ! $output =~ [Uu]sage: ]]; then
            failed=1
        fi
    done
done
status=0
output=$(run_ragon automations list 2>&1) || status=$?
printf 'automations list (exit %s)\n%s\n' "$status" "$output"
[[ $status == 1 && $output == *'available only on Linux'* ]] || failed=1
status=0
output=$(run_ragon automations --help 2>&1) || status=$?
printf 'automations --help (exit %s)\n%s\n' "$status" "$output"
[[ $status == 0 && $output != *LaunchAgent* ]] || failed=1
[[ $failed == 0 ]] || exit 1
finish_run
