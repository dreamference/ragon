#!/usr/bin/env bash
# est_minutes=12 needs=none
set -euo pipefail

export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-5787}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 5787 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(git -C "$RUN_REPO" rev-parse HEAD) == "$RUN_HEAD" ]]

copy_source ragon-rs desktop contracts specs scripts dreamference website
cd "$fixture/source"
rm ragon-rs/Cargo.toml
cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --lib native_backup_ | tee "$RUN_EVIDENCE/native.log"
for name in now_refuses schedule_refuses destination_refuses restore_refuses status_ignores_old_success_and_archive; do
    grep -Fxq "test admin::native_runner::tests::native_backup_$name ... ok" "$RUN_EVIDENCE/native.log"
done

cd desktop/ui
npm ci --ignore-scripts --no-audit --no-fund
npm test -- src/admin/pages/backups/backupsClick.test.tsx --reporter=json --outputFile="$RUN_EVIDENCE/page.json"
expect_vitest_passes "$RUN_EVIDENCE/page.json" 3
finish_run
