#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=platform-specific tools=rustc
# Run the uninstall survey against a temporary tree and a fixture mount table.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd -P)
head=$(git -C "$repo" rev-parse HEAD)
result=FAIL
fixture=
finish() {
    if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
    printf 'RUN-RESULT issue=5955 result=%s platform=linux head=%s needs=none\n' "$result" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
[[ $(uname -s) == Linux ]]
fixture=$(mktemp -d)
rustc --edition 2024 --test "$repo/ragon-rs/src/uninstall_venv.rs" -o "$fixture/uninstall-venv-tests"
"$fixture/uninstall-venv-tests" --exact tests::a_tree_with_a_mount_below_it_stays
result=PASS
