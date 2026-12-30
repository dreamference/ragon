#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=client
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n "$fixture" ]]; then rm -rf "$fixture" || rc=1; fi
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=6287 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if (( rc != 0 )); then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case "$(uname -s)" in
        Linux) platform=linux ;;
        Darwin) platform=mac ;;
        MINGW*|MSYS*|CYGWIN*) platform=windows ;;
    esac
fi

ragon=${RUN_RAGON:?set RUN_RAGON to the ragon built from RUN_HEAD}
fixture=$(mktemp -d)
cat > "$fixture/mac.json" <<'JSON'
{"system":"mac","pmset_custom":"AC Power:\n sleep 10\n womp 1\n","pmset_batt":"Now drawing from 'AC Power'","gpu_limit_mb":"0"}
JSON
cat > "$fixture/memory.json" <<'JSON'
{"administrator":true,"graphics_chip":true,"dedicated_mib":1872,"physical_mib":128682,
 "commit_used_mib":10079,"page_file_active_mib":30720,"page_files":["?:\\pagefile.sys"],
 "graphics_mib":2048,"graphics_options_mib":[2048,98304],"system_drive":"C:",
 "free_mib":1500000,"encryption_on":false,"restart_pending":false}
JSON
plan() {
    local rc=0
    "$ragon" server "$1" --plan --readings "$fixture/$2.json" > "$fixture/out" 2>&1 || rc=$?
    cat "$fixture/out"
    [[ "$rc" == 3 ]] && grep -Fq "$3" "$fixture/out"
}
plan setup mac '(pmset sleep): 10 now, 0 after'
plan memory memory 'graphics memory: 2 GB now, 96 GB after'
