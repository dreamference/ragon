#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,mac scope=shared kit=none tools=git,java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6365 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
name=unsupportedServerRequestGetsAMethodNotFoundReply
bash ./gradlew --no-daemon --max-workers=2 :core:test -x :core:germanMessagesTest \
    --tests "*.AppServerSessionTest.$name" >"$RUN_EVIDENCE/test.log" 2>&1
python3 - "$name" <<'PYTHON'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

cases = [case for result in Path("core/build/test-results/test").glob("TEST-*AppServerSessionTest.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
if len(cases) != 1 or cases[0].get("name") != sys.argv[1] or len(cases[0]):
    sys.exit("Expected the unsupported request regression to pass")
PYTHON
finish_run
