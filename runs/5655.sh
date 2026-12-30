#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5655 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs .github/workflows/messengers-e2e.yml
cd "$fixture/source"
# Use the same standalone bridge workspace as the messenger workflow.
sed -n '/cat > ragon-rs\/Cargo.toml/,/^          TOML$/s/^          //p' .github/workflows/messengers-e2e.yml | bash -e
cd ragon-rs
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo test -p ragon-chat -p ragon-signal --lib group_stop_ 2>&1 | tee "$RUN_EVIDENCE/group-stop.log"
test "$(grep -c '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/group-stop.log")" = 2
finish_run
