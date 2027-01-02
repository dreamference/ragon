#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,tar
set -euo pipefail

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || rc=1; fi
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

# Copy the standalone supervisor and its inputs without the Codex launcher manifest.
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6290.XXXXXX")
(cd "$repo/ragon-rs" && tar --exclude=target -cf - supervisor airgapped log safegit node-package telemetry-store vectors) |
    tar -xf - -C "$fixture"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=

# A filter that matches nothing exits 0, so the count is read too.
one() {
    local out
    out=$(cargo test --manifest-path "$fixture/supervisor/Cargo.toml" "${@:1:$#-1}" -- --exact "${@: -1}" 2>&1) || { printf '%s\n' "$out"; return 1; }
    printf '%s\n' "$out"
    grep -q '^test result: ok\. 1 passed' <<< "$out"
}
one --test memory_setup a_plan_without_rights_shows_the_change
one --test memory_setup a_plan_without_rights_shows_the_change_where_bitlocker_cannot_be_read
one --test host_setup a_windows_pc_shows_its_memory_plan_without_rights
one --lib memory_setup::tests::every_change_without_rights_names_the_rights_first
