#!/usr/bin/env bash
# est_minutes=5
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$root" || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
# A copy of the supervisor, the crates it takes by path and the tables ../log reads, without the
# folder above them (its manifest needs the Codex workspace). The lock file cargo writes stays out
# of the checkout.
result=FAIL
rc=1
test=git_for_a_job_repository_inherits_no_repository_location
# A filter that matches no test succeeds, so the test must be seen to pass.
if mkdir "$fixture/src" &&
    cp -R ragon-rs/supervisor ragon-rs/node-package ragon-rs/log ragon-rs/vectors "$fixture/src/" &&
    CARGO_TARGET_DIR="$fixture/target" cargo test --manifest-path "$fixture/src/supervisor/Cargo.toml" \
        --lib "$test" >"$fixture/log" 2>&1 &&
    grep -q "$test \.\.\. ok" "$fixture/log"; then
    result=PASS
    rc=0
else
    tail -n 40 "$fixture/log"
fi
printf 'RUN-RESULT issue=3946 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
