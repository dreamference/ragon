#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=platform-specific kit=none tools=git,cargo,python3.11,dpkg-deb,ssh-keygen,tar
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 7227 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
[[ $(uname -s) == Linux ]]
if [[ -z ${RUN_EXPORT:-} ]]; then
    export_codex
    RUN_EXPORT=$fixture/src
fi
cd "$RUN_EXPORT/codex-rs"
cmp "$RUN_REPO/ragon-rs/tests/update_standin_release.rs" ragon/tests/update_standin_release.rs
RAGON_VERSION=0.9.1 cargo test --release -j "${CARGO_BUILD_JOBS:-6}" -p ragon-launcher \
    --features standin-release --test update_standin_release 2>&1 | tee "$RUN_EVIDENCE/standin-release.log"
grep -Eq '^test result: ok\. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out$' "$RUN_EVIDENCE/standin-release.log"
finish_run
