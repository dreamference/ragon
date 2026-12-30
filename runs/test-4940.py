"""Check which disposable volume permits the live disk drill."""

import runpy
import sys
from pathlib import Path

proof = runpy.run_path(str(Path(__file__).with_name("4940.py")))
mib = 1024**2
before = ("name = 'node'\n[features]\nprimary_watchdog = false\n", "[features]\nother = true\n")
after = (
    "name = 'node'\n[features]\nprimary_watchdog = true\n",
    "[features]\nprimary_watchdog = true\nother = true\n",
)
assert tuple(map(proof["_switch"], before)) == after
size = 128 * mib
if sys.argv[1:] == ["red-volume"]:
    size = 1024 * mib * 128
free = size // 2
fill = proof["_disk_fill"](size, free)
assert 0 < free - fill < size // 20
status = "<li>web: passing</li>" if sys.argv[1:] != ["red"] else "<li>web: failed</li>"
assert proof["_recovery_answer"](11, 12, status, "web"), (
    "Changed PID without healthy watchdog status"
)
sys.stdout.write("PASS: feature switch preserves config and disk drill stays on bounded storage\n")
