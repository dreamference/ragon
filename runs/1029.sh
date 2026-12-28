#!/usr/bin/env bash
# est_minutes=5 needs=none platform=mac,linux scope=shared kit=none tools=npm
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 1029 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source desktop/ui desktop/shared desktop/electron/e2e ragon-rs/web .github/workflows/release-build.yml tests/test_desktop_real_e2e_workflow.py
cd "$fixture/source"
# The workflow test needs only PyYAML's pure Python implementation.
yaml_archive="$fixture/pyyaml.tar.gz"
yaml_url=https://files.pythonhosted.org/packages/05/8e/961c0007c59b8dd7729d542c61a4d537767a59645b82a0b521206e1e25c2/pyyaml-6.0.3.tar.gz
yaml_sha=d76623373421df22fb4cf8817020cbb7ef15c725b9d5e45f17e189bfc384190f
curl -fLSs --max-time 60 "$yaml_url" -o "$yaml_archive" || exit 1
printf '%s  %s\n' "$yaml_sha" "$yaml_archive" | shasum -a 256 -c - || exit 1
tar -xzf "$yaml_archive" -C "$fixture" pyyaml-6.0.3/lib/yaml || exit 1
PYTHONPATH="$fixture/pyyaml-6.0.3/lib" python3 -S - <<'PYTHON' 2>&1 | tee "$RUN_EVIDENCE/spec-count.log"
import __future__
from pathlib import Path

# Postpone the source test's annotations on the Python 3.8 shipped by older macOS.
source = Path("tests/test_desktop_real_e2e_workflow.py").resolve()
namespace = {"__file__": str(source), "__name__": "__run_proof__"}
exec(compile(source.read_bytes(), str(source), "exec", flags=__future__.annotations.compiler_flag), namespace)
test = "test_the_step_runs_the_real_spec_on_the_made_package_under_the_sandbox_profile_and_demands_every_spec"
namespace[test]()
print("Packaged spec count and pass guard verified")
PYTHON
cd desktop/ui
install_js 2>&1 | tee "$RUN_EVIDENCE/npm.log"
npm test -- src/host-inventory.test.ts src/uimatch.test.ts --reporter=json \
    --outputFile="$RUN_EVIDENCE/desktop.json" 2>&1 | tee "$RUN_EVIDENCE/desktop.log"
expect_vitest_passes "$RUN_EVIDENCE/desktop.json" 10 || exit 1
finish_run
