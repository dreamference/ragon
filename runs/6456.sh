#!/usr/bin/env bash
# est_minutes=3 needs=none
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
head=$(git -C "$root" rev-parse HEAD)
platform=${RUN_PLATFORM:-$(uname -s)}
fixture=
finish() {
    local status=$? result=FAIL
    trap - EXIT
    if [[ -n $fixture ]]; then rm -rf -- "$fixture" || status=1; fi
    if [[ $status == 0 ]]; then result=PASS; fi
    printf 'RUN-RESULT issue=6456 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ $result == PASS ]]
}
trap finish EXIT

fixture=$(mktemp -d)
cp -R "$root/ragon-rs/node-package/"{Cargo.toml,src} "$fixture/"
cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/Cargo.toml" --lib \
    models::tests::a_leftover_staging_journal_does_not_block_rollback -- --exact | tee "$fixture/test.log"
grep -q '1 passed; 0 failed' "$fixture/test.log"

# The order on the real apply: staged journal synced, renamed into place, directory synced, only
# then the first model move. Needs strace, so Linux only.
if [[ $(uname -s) == Linux ]]; then
    command -v strace >/dev/null
    strace -f -qq -yy -e trace=fsync,rename,renameat,renameat2 -o "$fixture/syscalls.log" \
        cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/Cargo.toml" --lib \
        models::tests::apply_records_replaced_and_added_models_in_the_on_disk_journal -- --exact >/dev/null
    awk '
        /fsync.*journal\.json\.tmp>.*= 0$/ { staged_sync = NR }
        /rename.*journal\.json\.tmp".*journal\.json".*= 0$/ { publish = NR }
        /fsync.*\/\.rollback>.*= 0$/ { rollback_sync = NR }
        /rename.*whisper\/small\.bin/ && !first_move { first_move = NR }
        END { exit !(staged_sync && staged_sync < publish && publish < rollback_sync && rollback_sync < first_move) }
    ' "$fixture/syscalls.log"
fi
