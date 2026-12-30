#!/usr/bin/env bash
# est_minutes=6 needs=none
set -u
cd "$(dirname "$0")/.." || exit 1
result=FAIL
fixture=$(mktemp -d)
trap 'rm -rf -- "$fixture"' EXIT
if cp -R ragon-rs/search-service ragon-rs/airgapped "$fixture/" &&
    cargo test --locked --manifest-path "$fixture/search-service/Cargo.toml" \
        a_time_limited_search_skips_engines_without_the_filter; then
    result=PASS
fi
printf 'RUN-RESULT issue=5986 result=%s platform=%s head=%s needs=none\n' \
    "$result" "$(uname -s)-$(uname -m)" "$(git rev-parse HEAD)"
[[ "$result" == PASS ]]
