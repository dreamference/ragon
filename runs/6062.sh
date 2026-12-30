#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6062 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
names=(undoDoesNotRepeatATurnThatAlreadyChangedFiles undoWaitsForTheRunningTurnToComplete)
bash ./gradlew --no-daemon --max-workers=2 :core:test -x :core:germanMessagesTest \
    --tests "*.ApprovalsTest.${names[0]}" --tests "*.ApprovalsTest.${names[1]}" 2>&1 | tee "$RUN_EVIDENCE/test.log"
python3 - "${names[@]}" <<'EOF'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

cases = [case for result in Path("core/build/test-results/test").glob("TEST-*ApprovalsTest.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
if sorted(case.get("name") for case in cases) != sorted(sys.argv[1:]) or any(len(case) for case in cases):
    sys.exit("Expected both turn undo regressions to pass")
EOF
finish_run
