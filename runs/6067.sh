#!/usr/bin/env bash
# est_minutes=10 needs=none platform=mac scope=platform-specific kit=none tools=git,java,python3
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6067 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
# The plug-in's half shows only on a disk that ignores case; a skipped test proves nothing.
[[ $(uname -s) == Darwin ]] || exit 1
copy_source ide/jetbrains desktop/ui ragon-rs/web/policy.json website/src/languages.json
cd "$fixture/source/ide/jetbrains"
bash ./gradlew --no-daemon --max-workers=2 :core:test -x :core:germanMessagesTest --tests "*.ApprovalsTest.undoOfACaseOnlyRenameIsNotRefused" 2>&1 | tee "$RUN_EVIDENCE/core.log"
python3 - core ApprovalsTest undoOfACaseOnlyRenameIsNotRefused <<'EOF'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

module, cls, name = sys.argv[1:]
cases = [case for result in Path(f"{module}/build/test-results/test").glob(f"TEST-*.{cls}.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
if len(cases) != 1 or cases[0].get("name") != name or len(cases[0]):
    sys.exit(f"Expected {cls}.{name} to pass")
EOF
bash ./gradlew --no-daemon --max-workers=2 :plugin:test --tests "*.IdeUndoCaseRenameTest.undoRenamesBackAFileWhoseNameChangedOnlyInCase" 2>&1 | tee "$RUN_EVIDENCE/plugin.log"
python3 - plugin IdeUndoCaseRenameTest undoRenamesBackAFileWhoseNameChangedOnlyInCase <<'EOF'
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

module, cls, name = sys.argv[1:]
cases = [case for result in Path(f"{module}/build/test-results/test").glob(f"TEST-*.{cls}.xml")
         for case in ET.parse(result).getroot().findall("testcase")]
if len(cases) != 1 or cases[0].get("name") != name or len(cases[0]):
    sys.exit(f"Expected {cls}.{name} to pass")
EOF
finish_run
