#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac
set -eu

platform=${RUN_PLATFORM:-unknown}
head=${RUN_HEAD:-unknown}
receipt() {
    status=$?
    result=FAIL
    if [ "$status" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=6251 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$status" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD)}
if [ -z "${RUN_PLATFORM:-}" ]; then
    case "$(uname -s)" in
        Linux) platform=linux ;;
        Darwin) platform=mac ;;
        *) exit 1 ;;
    esac
fi

cd "$repo/ragon-code-rs"
cargo test --locked --lib user_memory_ceilings_apply_with_repository_settings
