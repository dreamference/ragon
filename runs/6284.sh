#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared tools=cargo,git,tar
# Exercise the Mac power restore with recorded settings and a stand-in for pmset.
set -euo pipefail
repo=$(cd "$(dirname "$0")/.." && pwd -P)
head=$(git -C "$repo" rev-parse HEAD)
case $(uname -s) in
    Darwin) platform=mac ;;
    *) platform=linux ;;
esac
result=FAIL
fixture=
finish() {
    if [[ -n $fixture ]]; then rm -rf -- "$fixture"; fi
    printf 'RUN-RESULT issue=6284 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
fixture=$(mktemp -d)
# The launcher manifest needs the Codex workspace. Export only the standalone crate and its inputs.
git -C "$repo" archive "$head" ragon-rs/{supervisor,airgapped,log,safegit,node-package,vectors} |
    tar -xf - -C "$fixture"
test_name=macos_power::tests::a_failed_restore_keeps_the_saved_values
cargo test --manifest-path "$fixture/ragon-rs/supervisor/Cargo.toml" --lib --jobs "${CARGO_BUILD_JOBS:-4}" \
    -- --exact "$test_name" 2>&1 | tee "$fixture/test.log"
grep -Fxq "test $test_name ... ok" "$fixture/test.log"
result=PASS
