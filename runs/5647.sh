#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
set -u -o pipefail

result=FAIL
head=unknown
fixture=
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
[[ $platform != darwin ]] || platform=mac
receipt() {
    if [[ -n $fixture ]] && ! rm -rf -- "$fixture"; then
        result=FAIL
        printf 'RUN-RESULT issue=5647 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
        exit 1
    fi
    printf 'RUN-RESULT issue=5647 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap receipt EXIT

cd -- "$(dirname -- "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
jobs=${CARGO_BUILD_JOBS:-4}
if [[ -n ${RUN_HEAD:-} && $RUN_HEAD != "$head" ]]; then
    printf 'Expected checkout %s, got %s\n' "$RUN_HEAD" "$head" >&2
    exit 1
fi

# The launcher manifest belongs to the Codex export workspace. Stage the leaf crates
# and their relative assets at the requested revision so they can build standalone.
fixture=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-5647.XXXXXX") || exit 1
git archive "$head" ragon-rs | tar -xf - -C "$fixture" || exit 1
rm -- "$fixture/ragon-rs/Cargo.toml" || exit 1
cd -- "$fixture" || exit 1

if cargo test -j "$jobs" --manifest-path ragon-rs/web/Cargo.toml --test sync_hub sync_notices_recover_after_a_restart_overtakes_the_cursor &&
   cargo test -j "$jobs" --manifest-path ragon-rs/chat/Cargo.toml --lib sync_notice &&
   cargo test -j "$jobs" --manifest-path ragon-rs/signal/Cargo.toml --lib sync_notices_use_an_in_memory_generation_and_wait_while_airgapped; then
    result=PASS
    exit 0
fi
exit 1
