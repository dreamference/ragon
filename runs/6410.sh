#!/usr/bin/env bash
# est_minutes=12 needs=none platform=mac,linux scope=shared kit=none tools=cargo
# covers: the account's conversation store and its routes in ragon web: one sequence of commands on three messengers at the store and over HTTP, both bridges on one Coordinatr, accounts apart, groups refused, the air gap, forget under concurrent writes, night reports.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6410 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs codex-patches/Cargo.lock
# The launcher's manifest parses only inside the Codex workspace; the crates below it stand alone.
rm "$fixture/source/ragon-rs/Cargo.toml"
# Always a folder of its own: cargo takes a newer build of another commit for this one's.
export CARGO_TARGET_DIR="$fixture/target"
for crate in views web; do
    cp "$fixture/source/codex-patches/Cargo.lock" "$fixture/source/ragon-rs/$crate/Cargo.lock"
done

# run_tests LOG CRATE TEST-FILE COUNT: every test of the file passes, none is skipped, and there are COUNT.
run_tests() {
    (cd "$fixture/source/ragon-rs/$2" && cargo test --color never -j "${CARGO_BUILD_JOBS:-4}" --test "$3") > "$RUN_EVIDENCE/$1.log" 2>&1 || { tail -n 60 "$RUN_EVIDENCE/$1.log"; return 1; }
    grep -Eq "^test result: ok\. $4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out" "$RUN_EVIDENCE/$1.log"
}
(cd "$fixture/source/ragon-rs/views" && cargo test --color never -j "${CARGO_BUILD_JOBS:-4}" --lib \
    store::tests::forgetting_home_preserves_the_next_messages_history -- --exact) > "$RUN_EVIDENCE/forget.log" 2>&1 || {
    tail -n 40 "$RUN_EVIDENCE/forget.log"
    exit 1
}
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out' "$RUN_EVIDENCE/forget.log" || exit 1
run_tests store views store 16 || exit 1
run_tests web web views 9 || exit 1
finish_run
