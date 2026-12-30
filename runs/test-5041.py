"""Check signed watchdog evidence against a deliberate wrong native result."""

import runpy
import sys
import tempfile
from pathlib import Path

proof = runpy.run_path(str(Path(__file__).with_name("5041.py")))
head = "a" * 40
run = {
    "head_sha": head,
    "path": proof["WORKFLOW"],
    "event": proof["WORKFLOW_EVENT"],
    "repository": {"full_name": proof["PRODUCT_REPO"]},
    "head_repository": {"full_name": proof["PRODUCT_REPO"]},
    "id": 42,
    "run_attempt": 2,
    "status": proof["COMPLETED"],
}
target = "aarch64-apple-darwin"
steps = [
    {"name": name, "number": index, "conclusion": proof["SUCCESS"]}
    for index, name in enumerate(proof["MAC_STEPS"], 1)
]
if sys.argv[1:] == ["red"]:
    steps[1]["conclusion"] = "failure"
jobs = {
    "jobs": [{"name": target, "run_id": 42, "run_attempt": 2, "head_sha": head, "steps": steps}]
}
proof["_hosted"](run, jobs, head, target)
with tempfile.TemporaryDirectory() as work:
    package, installed = (Path(work) / name for name in ("package", "installed"))
    package.write_bytes(b"fixture bytes")
    installed.write_bytes(package.read_bytes())
    proof["_verify_bytes"](installed, package)
sys.stdout.write("PASS: signed workflow steps and installed bytes match\n")
