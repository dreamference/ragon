"""Check the real Mac setup output gate with good and repeated consent."""

import runpy
import subprocess
import sys
from pathlib import Path

proof = runpy.run_path(str(Path(__file__).with_name("4913.py")))
pmset = """Battery Power:
 sleep 7
AC Power:
 sleep 15
 autorestart 0
 womp 0
 displaysleep 10
"""
assert proof["_ac_settings"](pmset) == {
    "sleep": "15",
    "autorestart": "0",
    "womp": "0",
    "displaysleep": "10",
}
report = (
    proof["REPORT"]
    + b"\nchange  (pmset sleep)\nchange  (pmset autorestart)\nchange  (pmset womp)\n"
    + proof["PROMPT"]
)
if sys.argv[1:] == ["red"]:
    report += proof["PROMPT"]
proof["_proof_report"](report, proof["WANTED"])
calls = []
subprocess.run = lambda args, **_options: calls.append(args)
proof["_set_power"]({"sleep": "15"})
assert calls == [["/usr/bin/pmset", "-c", "sleep", "15"]]
sys.stdout.write("PASS: parsed AC settings and required one report and one consent prompt\n")
