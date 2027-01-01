#!/usr/bin/env bash
# est_minutes=45 needs=none platform=linux,mac scope=platform-specific kit=none tools=git,python3.11,cargo
# A Mac older than the newest pin gets the newest browser it can run, and Ragon starts it by its own
# path, not by the link. On a Mac the browser that `install` picks is also downloaded from its
# publisher into a throw-away folder and started that way.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-6958}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | sed 's/Darwin/mac/;s/Linux/linux/')}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
source "$RUN_REPO/runs/common.bash"
start_run 6958 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
prepare_run_python > /dev/null
export_codex
cd "$fixture/source"
test=tests/test_clean_browser_installer.py::test_macos_too_old_for_the_newest_browser_gets_the_newest_one_it_can_run
run_pytest 2 "$test"
linked=read_tools::a_mac_starts_the_linked_browser_by_the_path_the_link_leads_to
(cd "$fixture/src/codex-rs" && CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}" \
    cargo test --release -p ragon-browser --lib "$linked") 2>&1 | tee "$RUN_EVIDENCE/cargo.log" | tail -n 20
expect_cargo_pass "$RUN_EVIDENCE/cargo.log" "$linked"
if [[ $RUN_PLATFORM == mac ]]; then
    PYTHONPATH="$PWD" python3 - "$fixture" <<'PY' 2>&1 | tee "$RUN_EVIDENCE/browser.log"
import fcntl
import os
import platform
import select
import shutil
import subprocess
import sys
import urllib.request
from pathlib import Path

from dreamference.runner import CleanBrowserInstaller

fixture = Path(sys.argv[1])
home = fixture / "ragon"
print("macOS", platform.mac_ver()[0])
# Fetched here and installed as `--from` does: this folder has no `ragon` to say the network is open.
pin = CleanBrowserInstaller.pin_for()
archive = fixture / pin["archive_name"]
with urllib.request.urlopen(pin["url"], timeout=600) as response, archive.open("wb") as out:
    shutil.copyfileobj(response, out)
if not CleanBrowserInstaller.install(codex_home=home, archive=archive):
    sys.exit("install failed")
# As Ragon starts it: by the path the link leads to, spoken to over the DevTools pipe (fds 3 and 4).
from_ragon, to_browser = os.pipe()
from_browser, to_ragon = os.pipe()


def pipe_ends():
    # Copies above 10 first: neither end may be lost when the other takes its number.
    read, write = (fcntl.fcntl(end, fcntl.F_DUPFD, 10) for end in (from_ragon, to_ragon))
    os.dup2(read, 3)
    os.dup2(write, 4)


browser = subprocess.Popen(
    [
        str(CleanBrowserInstaller.link_path(home).resolve()),
        "--headless",
        "--use-mock-keychain",
        "--no-first-run",
        "--remote-debugging-pipe",
        f"--user-data-dir={fixture / 'profile'}",
        "about:blank",
    ],
    preexec_fn=pipe_ends,
    close_fds=False,
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=(fixture / "chrome.log").open("wb"),
)
os.close(from_ragon)
os.close(to_ragon)
reply = b""
try:
    try:
        os.write(to_browser, b'{"id":1,"method":"Browser.getVersion"}\0')
    except BrokenPipeError:
        pass  # It ended already; what it said is printed below.
    while not reply.endswith(b"\0") and select.select([from_browser], [], [], 120)[0]:
        chunk = os.read(from_browser, 4096)
        if not chunk:
            break
        reply += chunk
finally:
    browser.kill()
    browser.wait()
print(reply.decode(errors="replace"))
if f'Chrome/{pin["version"]}'.encode() not in reply:
    said = (fixture / "chrome.log").read_text(errors="replace")[-2000:]
    sys.exit(f"the installed browser did not answer: {said}")
print("the installed browser ran")
PY
fi
finish_run
