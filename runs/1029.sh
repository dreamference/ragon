#!/usr/bin/env bash
# est_minutes=5 needs=none platform=mac,linux scope=shared kit=none
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 1029 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop/ui desktop/shared desktop/electron/e2e ragon-rs/web .github/workflows/release-build.yml tests/test_desktop_real_e2e_workflow.py
cd "$fixture/source"
python3 -m venv "$fixture/python"
"$fixture/python/bin/python" -m pip --disable-pip-version-check --no-input install PyYAML==6.0.3 2>&1 |
    tee "$RUN_EVIDENCE/python-deps.log"
"$fixture/python/bin/python" - <<'PY' 2>&1 | tee "$RUN_EVIDENCE/spec-count.log"
import runpy

test = "test_the_step_runs_the_real_spec_on_the_made_package_under_the_sandbox_profile_and_demands_every_spec"
runpy.run_path("tests/test_desktop_real_e2e_workflow.py")[test]()
print("Packaged spec count and pass guard verified")
PY
cd desktop/ui
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/host-inventory.test.ts src/uimatch.test.ts --reporter=dot 2>&1 |
    tee "$RUN_EVIDENCE/desktop.log"
finish_run
