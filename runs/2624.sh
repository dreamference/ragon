#!/usr/bin/env bash
# est_minutes=3
set -u
root=$(cd "$(dirname "$0")/.." && pwd) || exit 1
cd "$root" || exit 1
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
fixture=$(mktemp -d) || exit 1
trap 'rm -rf -- "$fixture"' EXIT
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
result=PASS
rc=0
# A filter that matches no test succeeds, so each test must be seen to pass.
for test in a_way_through_a_plain_file_or_a_slash_after_one_leads_nowhere \
    the_folders_to_watch_are_the_one_of_the_file_and_the_one_of_each_link; do
    if ! CARGO_TARGET_DIR="$fixture/target" cargo test --manifest-path ragon-rs/airgapped/Cargo.toml \
        --lib "$test" >"$fixture/log" 2>&1 || ! grep -q "$test \.\.\. ok" "$fixture/log"; then
        cat "$fixture/log"
        result=FAIL
        rc=1
    fi
done
printf 'RUN-RESULT issue=2624 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
