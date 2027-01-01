#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,mac scope=platform-specific kit=none tools=git,python3.11
# A Mac older than the newest pin gets the newest browser it can run. On a Mac the browser that
# `install` picks is downloaded from its publisher into a throw-away folder and started.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6958}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | sed 's/Darwin/mac/;s/Linux/linux/')}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6958 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source dreamference tests scripts pyproject.toml conftest.py
cd "$fixture/source"
prepare_run_python > /dev/null
test=tests/test_clean_browser_installer.py::test_macos_too_old_for_the_newest_browser_gets_the_newest_one_it_can_run
run_pytest 2 "$test"
if [[ $RUN_PLATFORM == mac ]]; then
    PYTHONPATH="$PWD" python3 - "$fixture" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/browser.log"
import platform
import subprocess
import sys
from pathlib import Path

from dreamference.runner import CleanBrowserInstaller

fixture = Path(sys.argv[1])
home = fixture / "ragon"
print("macOS", platform.mac_ver()[0])
if not CleanBrowserInstaller.install(codex_home=home):
    sys.exit("install failed")
page = subprocess.run(
    [
        str(CleanBrowserInstaller.link_path(home)),
        "--headless=new",
        "--use-mock-keychain",
        "--no-first-run",
        f"--user-data-dir={fixture / 'profile'}",
        "--dump-dom",
        "data:text/html,<p>the browser ran</p>",
    ],
    capture_output=True,
    text=True,
    timeout=120,
    check=False,
)
if page.returncode != 0 or "the browser ran" not in page.stdout:
    sys.exit(f"the installed browser did not run ({page.returncode}): {page.stderr[-2000:]}")
print("the installed browser ran")
PY
fi
finish_run
