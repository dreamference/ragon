#!/usr/bin/env bash
# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=git,java,python3
# The fault is in how cmd.exe reads a line: only Windows runs the test that starts a real .cmd. A skipped test is no proof.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5067 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
bash ./gradlew --no-daemon --max-workers=2 :core:test -x :core:germanMessagesTest \
    --tests "*.BatchStartTest" 2>&1 | tee "$RUN_EVIDENCE/test.log"
python3 - <<'PY'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

cases = [case for result in Path("core/build/test-results/test").glob("TEST-*BatchStartTest.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
skipped = [case.get("name") for case in cases if case.find("skipped") is not None]
failed = [case.get("name") for case in cases if case.find("failure") is not None or case.find("error") is not None]
if len(cases) != 3 or failed or skipped:
    sys.exit(f"Expected three batch start tests to run and pass: ran={len(cases)} failed={failed} skipped={skipped}")
PY
finish_run
