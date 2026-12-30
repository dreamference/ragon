#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,mac scope=shared kit=none tools=git,java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6065 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
bash ./gradlew --no-daemon --max-workers=2 :plugin:test --tests "*.ProjectServiceRequestTest.theWindowsThreadIsActedOnNotTheLastOneHeard" 2>&1 | tee "$RUN_EVIDENCE/plugin.log"
python3 - plugin ProjectServiceRequestTest theWindowsThreadIsActedOnNotTheLastOneHeard <<'EOF'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

module, cls, name = sys.argv[1:]
cases = [case for result in Path(f"{module}/build/test-results/test").glob(f"TEST-*.{cls}.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
skipped_is_fine = cls == "IdeUndoCaseRenameTest" and sys.platform == "linux"
if len(cases) != 1 or cases[0].get("name") != name or any(c.tag != "skipped" or not skipped_is_fine for c in cases[0]):
    sys.exit(f"Expected {cls}.{name} to pass")
EOF
finish_run
