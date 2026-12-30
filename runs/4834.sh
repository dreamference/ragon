#!/usr/bin/env bash
# Verify that chat status on a scratch secondary with a reachable primary names that primary.
# est_minutes=10
# needs=none
set -uo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd -P)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=${RUN_HEAD:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)}
result=FAIL

run_regression() (
    # A source checkout's launcher manifest needs the Codex export's workspace.
    fixture=$(mktemp -d) || return 1
    trap 'rm -rf -- "$fixture"' EXIT
    tar -C "$repo" --exclude=ragon-rs/Cargo.toml --exclude=target -cf - ragon-rs |
        tar -xf - -C "$fixture" || return 1
    cargo test --manifest-path "$fixture/ragon-rs/chat/Cargo.toml" --test operator_cli \
        secondary_status_names_primary -- --exact
)

if output=$(run_regression 2>&1); then
    if grep -q '^test secondary_status_names_primary \.\.\. ok$' <<<"$output"; then
        result=PASS
    fi
fi
printf '%s\n' "$output"
printf 'RUN-RESULT issue=4834 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ "$result" == PASS ]]
