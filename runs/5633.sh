#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=git,java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5633 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
name=stableAncestorAliasSupportsPreviewAndUndo
bash ./gradlew --no-daemon --max-workers=2 :core:test --tests "*.ApprovalsTest.$name" 2>&1 | tee "$RUN_EVIDENCE/test.log"
python3 - "$name" <<'PY'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

tests = [case for result in Path("core/build/test-results/test").glob("TEST-*.xml")
         for case in ET.parse(result).getroot().findall("testcase") if case.get("name") == sys.argv[1]]
if len(tests) != 1 or any(len(case) for case in tests):
    sys.exit("Expected the native diff and undo regression to pass")
PY
finish_run
