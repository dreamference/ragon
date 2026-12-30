#!/usr/bin/env bash
# est_minutes=5
# needs=none
set -uo pipefail

cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD)
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
result=FAIL
rc=1
if fixture=$(mktemp -d); then
    trap 'rm -rf -- "$fixture"' EXIT
    if git archive "$head" ragon-rs/image-search ragon-rs/safegit \
        ragon-rs/supervisor/sidecars/image-search.json | tar -xf - -C "$fixture" &&
        cargo test --locked --manifest-path "$fixture/ragon-rs/image-search/Cargo.toml" --lib \
            config::tests::unnamed_image_search_does_not_take_a_port_from_either_of_two_services \
            -- --exact --include-ignored; then
        result=PASS
        rc=0
    fi
fi
printf 'RUN-RESULT issue=4446 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$rc"
