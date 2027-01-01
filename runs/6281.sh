#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark scope=shared kit=none tools=cargo,tar
set -euo pipefail

for tool in cargo tar; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        printf 'BLOCKED: %s is required\n' "$tool"
        exit 75
    fi
done

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
fixture=
receipt() {
    local rc=$? result=FAIL
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || rc=1; fi
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=6281 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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

# The launcher manifest above the crates needs the Codex workspace. Copy only the standalone crate and its inputs.
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6281.XXXXXX")
(cd "$repo/ragon-rs" && tar --exclude=target -cf - supervisor airgapped log safegit node-package telemetry-store vectors) |
    tar -xf - -C "$fixture"
out=$(cargo test --manifest-path "$fixture/supervisor/Cargo.toml" --test host_setup_windows a_refused_memory_step_after_network_changes_is_not_nothing_changed 2>&1) || { printf '%s\n' "$out"; exit 1; }
printf '%s\n' "$out"
grep -q '^test result: ok\. 1 passed' <<< "$out"
