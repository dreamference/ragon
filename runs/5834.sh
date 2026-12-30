#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=cargo,npm
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5834 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-docs-rs ragon-code-rs ragon-rs desktop/ui
cargo test --manifest-path "$fixture/source/ragon-docs-rs/Cargo.toml" -j 4 --lib -- \
    --exact discover::tests::bom_marked_utf16_text_is_indexable \
    index::tests::a_text_file_an_older_version_took_for_binary_is_sniffed_again_once 2>&1 | tee "$RUN_EVIDENCE/docs.log"
grep -Eq '^test result: ok\. 2 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/docs.log"
cd "$fixture/source/desktop/ui"
install_js
npm test -- src/files.test.ts src/FileView.test.tsx -t '#5834' --reporter=json --outputFile="$RUN_EVIDENCE/files.json"
expect_vitest_passes "$RUN_EVIDENCE/files.json" 2 '#5834'
finish_run
