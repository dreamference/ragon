#!/usr/bin/env bash
# est_minutes=35 needs=none platform=linux,spark scope=shared kit=none tools=git,node,npm,cargo,python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6152 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

prepare_run_python
if [[ -e "$RUN_REPO/codex/.git" ]]; then
    copy_source desktop ragon-rs/web ragon-rs/tests/fixtures ragon-rs/vectors \
        contracts conformance/admin-api dreamference/admin/admin_actions.json website/src/languages.json
    (cd "$RUN_REPO" && "$RUN_PYTHON" - "$fixture" <<'PYTHON'
import shlex
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder, RELEASE_PROFILE_OVERRIDES

fixture = Path(sys.argv[1])
export = str(fixture / "src")
if not CodexBrandedBuilder.prepare_source(export):
    sys.exit("Could not export the pinned workspace")
v8 = CodexBrandedBuilder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not verify the V8 build input")
env = {**RELEASE_PROFILE_OVERRIDES, **v8}
(fixture / "codex.env").write_text("".join(f"export {name}={shlex.quote(value)}\n" for name, value in env.items()))
PYTHON
    )
    source "$fixture/codex.env"
else
    export_codex
fi

cd "$fixture/source/desktop/ui"
install_js >"$RUN_EVIDENCE/npm.log" 2>&1
npm test -- src/AppChatNavigation.test.tsx -t '#6152' --maxWorkers=2 \
    --reporter=default --reporter=json --outputFile.json="$RUN_EVIDENCE/vitest.json" | tee "$RUN_EVIDENCE/vitest.log"
expect_vitest_passes "$RUN_EVIDENCE/vitest.json" 1 '#6152'

cd "$fixture/src"
git apply "$RUN_REPO/codex-tests/patches/0033-tests-attached-image-warning.patch"
cd codex-rs
export RAGON_UPSTREAM_TESTS=1 CARGO_INCREMENTAL=0 CARGO_PROFILE_CI_TEST_DEBUG=false
export CARGO_PROFILE_CI_TEST_STRIP=debuginfo RUST_MIN_STACK=8388608
name=session::tests::unreadable_local_image_emits_user_warning
cargo test --profile ci-test -p codex-core --lib -j "${RAGON_RUN_CARGO_JOBS:-4}" \
    -- "$name" --exact 2>&1 | tee "$RUN_EVIDENCE/core.log"
expect_cargo_pass "$RUN_EVIDENCE/core.log" "$name"
finish_run
