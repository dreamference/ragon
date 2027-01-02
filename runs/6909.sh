#!/usr/bin/env bash
# est_minutes=7 needs=none platform=linux,spark scope=shared tools=python3.11,cargo,git,node,npm,openssl,ssh-keygen
# covers: The way back after an update with accounts, who may let the daemon update, and the Updates page.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6909 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
source_head=$(git -C "$RUN_REPO" rev-parse --verify HEAD) || exit 1
source_status=$(git -C "$RUN_REPO" status --porcelain --untracked-files=no) || exit 1
if [[ "$source_head" != "$RUN_HEAD" || -n "$source_status" ]]; then
    printf '%s\n' 'The source checkout must match RUN_HEAD and have clean tracked files.' >&2
    exit 1
fi

require_kit || exit 1
RAGON_CANDIDATE_BIN=$(linux_launcher) || exit 1
# With the gates on, a missing program fails here instead of being skipped.
export RAGON_CANDIDATE_BIN RAGON_RELEASE_GATE=1 RAGON_CONFORM_RAGON=$RAGON_CANDIDATE_BIN RAGON_REQUIRE_CONFORM=1
prepare_run_python || exit 1

copy_source ragon-rs/update-rollback desktop ragon-rs/web/policy.json ragon-rs/web/admin-rest.json || exit 1
cd "$fixture/source/desktop/ui"
install_js > "$RUN_EVIDENCE/ui-deps.log" 2>&1 || exit 1
npm test -- src/admin/pages/updates/updates.test.tsx --maxWorkers=2 \
    --reporter=json --outputFile="$RUN_EVIDENCE/updates-page.json" || exit 1
expect_vitest_passes "$RUN_EVIDENCE/updates-page.json" 24 || exit 1

cd "$RUN_REPO"
# The last file asks the kit's own `ragon-rescue` whether it reads the accounts of this version.
run_pytest 27 tests/test_daemon_update.py tests/test_node_rollback_with_accounts.py \
    tests/test_update_rollback_table_forms.py || exit 1

# An update of 0.9.12 to this version: what its own undo does, what the way back by hand says, and two homes.
# A target folder of its own: in a shared one cargo takes another copy's library for this one.
CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 cargo test -j "${CARGO_BUILD_JOBS:-4}" \
    --manifest-path "$fixture/source/ragon-rs/update-rollback/Cargo.toml" --test tables 2>&1 | tee "$RUN_EVIDENCE/tables.log"
grep -Eq '^test result: ok\. 9 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/tables.log"
finish_run
