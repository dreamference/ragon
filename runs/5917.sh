#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac,windows scope=shared
# RUN_EXPORT is the prepared workspace containing the launcher and its patched dependencies.
set -eu

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
receipt() {
    rc=$?
    result=FAIL
    if [ "$rc" -eq 0 ]; then result=PASS; fi
    printf 'RUN-RESULT issue=5917 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    if [ "$rc" -ne 0 ]; then exit 1; fi
}
trap receipt EXIT

cd "${RUN_REPO:-$(dirname "$0")/..}"
head=${RUN_HEAD:-$(git rev-parse HEAD)}
cargo test --release -j "${RUN_CARGO_JOBS:-4}" \
    --manifest-path "${RUN_EXPORT:?prepare the release workspace and set RUN_EXPORT}/Cargo.toml" \
    -p ragon-launcher --lib worktree::tests::apply_refuses_
npm --prefix desktop/electron test -- src/worktree.test.ts -t "handoff preserves the source and branch"
