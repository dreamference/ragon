#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac scope=platform-specific kit=none tools=java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6839 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
bash ./gradlew --no-daemon --max-workers=2 :core:test --tests '*.UserPathGapsTest' \
    --tests '*.AppServerSessionTest.aLateRefusalIsWaitedFor' 2>&1 | tee "$RUN_EVIDENCE/core.log"
bash ./gradlew --no-daemon --max-workers=2 :plugin:test --tests '*.RagonPanelTest' 2>&1 |
    tee "$RUN_EVIDENCE/plugin.log"
python3 - <<'PY'
from pathlib import Path
import xml.etree.ElementTree as ET

for module, name, count in (
    ("core", "UserPathGapsTest", 3),
    ("core", "AppServerSessionTest", 1),
    ("plugin", "RagonPanelTest", 4),
):
    results = Path(module, "build/test-results/test").glob(f"TEST-*.{name}.xml")
    cases = [case for result in results for case in ET.parse(result).getroot().findall("testcase")]
    if len(cases) != count or any(len(case) for case in cases):
        raise SystemExit(f"Expected {count} passing cases in {name}")
PY
finish_run
