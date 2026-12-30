#!/usr/bin/env bash
# est_minutes=20 needs=none platform=linux scope=shared kit=none
set -euo pipefail

root=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || printf unknown)}
platform=${RUN_PLATFORM:-linux}
source=${RUN_CODEX_SOURCE:-$root/codex}
result=FAIL
fixture=
finish() {
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || result=FAIL; fi
    printf 'RUN-RESULT issue=6464 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT

pin=$(git -C "$root" rev-parse "$head:codex")
fixture=$(mktemp -d "${RUN_WORK_DIR:-${TMPDIR:-/tmp}}/ragon-6464.XXXXXXXX")
git -C "$source" archive "$pin" | tar -xf - -C "$fixture"
cd "$fixture"
git init -q
mkdir -p codex-rs/ragon
cp "$root/ragon-rs/relocated_rollouts.rs" codex-rs/ragon/
git apply "$root/codex-patches/0088-restored-home-rollouts.patch"
git apply "$root/codex-tests/patches/0030-tests-restored-home-rollouts.patch"
cd codex-rs
cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p codex-thread-store --lib restored_home_reads_selected_
result=PASS
