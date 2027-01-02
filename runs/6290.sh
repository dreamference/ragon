#!/usr/bin/env bash
# est_minutes=3 needs=none
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
receipt() {
    local rc=$? result=FAIL
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=6290 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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

# A filter that matches nothing exits 0, so the count is read too.
one() {
    local out
    out=$(cargo test --manifest-path "$repo/ragon-rs/supervisor/Cargo.toml" "${@:1:$#-1}" -- --exact "${@: -1}" 2>&1) || { printf '%s\n' "$out"; return 1; }
    printf '%s\n' "$out"
    grep -q '^test result: ok\. 1 passed' <<< "$out"
}
one --test memory_setup a_plan_without_rights_shows_the_change
one --test memory_setup a_plan_without_rights_shows_the_change_where_bitlocker_cannot_be_read
one --test host_setup a_windows_pc_shows_its_memory_plan_without_rights
one --lib memory_setup::tests::every_change_without_rights_names_the_rights_first
