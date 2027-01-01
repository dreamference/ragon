#!/usr/bin/env bash
# est_minutes=1 needs=none
set -uo pipefail

result=FAIL
head=unknown
fixture=
finish() {
    if [[ -n $fixture ]]; then
        rm -rf -- "$fixture"
    fi
    printf 'RUN-RESULT issue=6947 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)" "$head"
}
trap finish EXIT

cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse --verify HEAD) || exit 1
fixture=$(mktemp -d) || exit 1
git archive "$head" ragon-rs/safegit | tar -xf - -C "$fixture" || exit 1

output=$(cargo test --offline --manifest-path "$fixture/ragon-rs/safegit/Cargo.toml" --lib \
    nested::tests::a_bare_repository_with_mixed_case_store_names_is_found -- --exact 2>&1)
status=$?
printf '%s\n' "$output"
if [[ $status == 0 ]] && grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' <<<"$output"; then
    result=PASS
    exit 0
fi
exit 1
