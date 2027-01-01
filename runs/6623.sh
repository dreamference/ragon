#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=shared kit=none tools=cargo
# Tracker #6623 exercises the lock fixture with the test executable under a tmpfs mount.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
TMPDIR=/var/tmp start_run 6623 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
command -v bwrap >/dev/null || exit 1
copy_source ragon-docs-rs ragon-code-rs ragon-rs/airgapped ragon-rs/safegit
target=$(realpath -m -- "${CARGO_TARGET_DIR:-$fixture/target}")
case "$target" in
    /mnt/*|/var/tmp/*) ;;
    *) target=$fixture/target ;;
esac
name=a_lock_on_another_file_system_is_not_held
log=$RUN_EVIDENCE/6623.log
env -u RAGON_DOCS_LOCK_CHILD cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" \
    --locked --target-dir "$target" -j "${CARGO_BUILD_JOBS:-4}" --test index "$name" \
    -- --exact --show-output > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
expect_cargo_pass "$log" "$name"
if grep -Fq 'skipped:' "$log"; then
    tail -n 25 "$log"
    exit 1
fi
finish_run
