#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared tools=cargo,git,python3,tar
# Exercise node uninstall with an install record for the advisor binary.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd -P)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
finish() {
    if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
    printf 'RUN-RESULT issue=6211 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
[[ $(uname -s) == Linux ]]
fixture=$(mktemp -d)
workspace=${RAGON_TEST_WORKSPACE:-}
if [[ -z $workspace ]]; then
    source "$repo/runs/common.bash"
    RUN_REPO=$repo
    export_codex
    workspace=$fixture/src/codex-rs
fi
cmp "$repo/ragon-rs/src/uninstall.rs" "$workspace/ragon/src/uninstall.rs"
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$fixture/home" TMPDIR="$fixture"
mkdir "$HOME"
cd "$workspace"
test_name=uninstall::tests::uninstall_node_removes_recorded_advisor_binary_on_spark
cargo test --release -p ragon-launcher --lib -- --exact "$test_name" 2>&1 | tee "$fixture/test.log"
grep -Fxq "test $test_name ... ok" "$fixture/test.log"
result=PASS
