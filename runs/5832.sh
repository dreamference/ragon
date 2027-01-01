#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo,npm
set -eu
source "$(dirname "$0")/common.bash"
start_run 5832 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
git -C "$RUN_REPO" archive "$RUN_HEAD" ragon-rs desktop |
    tar -xf - -C "$fixture"
rm "$fixture/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
cd "$fixture/ragon-rs/web"
for test in uploads_keep_extension_on_duplicate_long_unicode_names uploads_keep_extension_on_long_ascii_names; do
    log="$RUN_EVIDENCE/5832-$test.log"
    cargo test -j 4 --lib "server::tests::$test" -- --exact > "$log" 2>&1 ||
        { tail -n 25 "$log"; exit 1; }
    grep -q '^test result: ok\. 1 passed; 0 failed;' "$log"
done
cd "$fixture/desktop/electron"
log="$RUN_EVIDENCE/5832-electron.log"
ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts --no-audit --no-fund > "$log" 2>&1 ||
    { tail -n 25 "$log"; exit 1; }
NO_COLOR=1 npm test -- src/ask.test.ts -t '#5832' --maxWorkers=2 >> "$log" 2>&1 ||
    { tail -n 25 "$log"; exit 1; }
grep -Eq '^ *Tests +2 passed' "$log"
finish_run
