#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# Verify citation of the audit retention in a checked Ask reply.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-4427}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${TMPDIR:-/tmp}/ragon-proof-4427-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 4427 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs
rm -f "$fixture/source/ragon-rs/Cargo.toml"
for test in an_audit_retention_answer_in_other_words_still_cites_the_retention_fact \
    ordinary_wordings_of_the_audit_retention_cite_it \
    a_different_duration_or_subject_does_not_cite_audit_retention; do
    name=admin::ask::tests::$test
    log=$RUN_EVIDENCE/$test.log
    cargo test -j "${CARGO_BUILD_JOBS:-4}" --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" \
        --lib "$name" -- --exact > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
done
finish_run
