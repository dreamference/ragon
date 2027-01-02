#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac,spark
set -euo pipefail

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
receipt() {
    local rc=$? result=FAIL
    if [[ -n ${fixture:-} ]]; then rm -rf -- "$fixture" || rc=1; fi
    if (( rc == 0 )); then result=PASS; fi
    printf 'RUN-RESULT issue=6293 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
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

case "$(uname -s)" in
    Linux|Darwin) ;;
    *) echo "The Mac restore fixture needs a Unix build host."; exit 1 ;;
esac
fixture=$(mktemp -d)
# Copy the standalone crate and its sibling inputs without the launcher manifest.
tar -C "$repo/ragon-rs" --exclude=target -cf - supervisor airgapped log safegit node-package telemetry-store vectors \
    | tar -xf - -C "$fixture"
out=$(cargo test --manifest-path "$fixture/supervisor/Cargo.toml" --test host_setup_mac restore_without_rights_says_sudo 2>&1) || { printf '%s\n' "$out"; exit 1; }
printf '%s\n' "$out"
grep -q '^test result: ok\. 1 passed' <<< "$out"
