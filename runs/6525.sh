#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac scope=shared kit=none tools=java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6525 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
name=aWindowOfAnEarlierSessionAnswersNothing
bash ./gradlew --no-daemon --max-workers=2 :plugin:test --tests "*.DiffToolbarTest.$name" 2>&1 | tee "$RUN_EVIDENCE/plugin.log"
python3 - "$name" <<'PY'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

cases = [
    case
    for result in Path("plugin/build/test-results/test").glob("TEST-*.DiffToolbarTest.xml")
    for case in ET.parse(result).getroot().findall("testcase")
]
if len(cases) != 1 or cases[0].get("name") != sys.argv[1] or len(cases[0]):
    sys.exit("Expected the earlier-session toolbar test to pass")
PY
finish_run
