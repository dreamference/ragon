#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Proves the shipped default of [features] node_pairing_v2: on until the user writes otherwise, and off for a file
# that cannot be read or parsed. The Windows installer's reader is checked too where pwsh is on PATH.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 385 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source dreamference install.sh install.ps1 ragon-rs/web/tests/fixtures/node-pairing-switch.json tests/windows tests/fixtures/fit-win
cd "$fixture/source"
# The two package __init__ files are stubbed, so no installed package is needed (Python 3.11+).
HOME="$fixture/home" python3 -I - "$fixture/source" <<'PYTHON' 2>&1 | tee "$RUN_EVIDENCE/switch.log"
import json
import os
import subprocess
import sys
import types
from pathlib import Path

source = Path(sys.argv[1])
for name in ("dreamference", "dreamference.node"):
    package = types.ModuleType(name)
    package.__path__ = [str(source / name.replace(".", "/"))]
    sys.modules[name] = package
sys.modules["dreamference"].__version__ = "0"  # read by modules the switch reader imports
from dreamference.node.node_settings import NodeSettings

config = Path(os.environ["HOME"]) / ".config/dreamference/config.toml"
config.parent.mkdir(parents=True)
installer = (source / "install.sh").read_text(encoding="utf-8")
start = installer.index("\nmac_pairing_enabled() {")
function = installer[start : installer.index("\n}\n", start) + 3]
cases = (
    ("no file", None, True),
    ("empty file", "", True),
    ("other keys", "[features]\nother = true\n", True),
    ("turned on", "[features]\nnode_pairing_v2 = true\n", True),
    ("opted out", "[features]\nnode_pairing_v2 = false\n", False),
    ("broken file", "[features\nnode_pairing_v2 = false\n", False),
)
table = json.loads((source / "ragon-rs/web/tests/fixtures/node-pairing-switch.json").read_text(encoding="utf-8"))
cases += tuple((case["name"], case["text"], case["on"]) for case in table if "text" in case)
# The installer's python3: this one, and one that has no tomllib, as Apple's.
tools = {}
for name, hidden in (("tomllib", ""), ("no-tomllib", "import sys; sys.modules['tomllib'] = None\n")):
    tools[name] = source.parent / name
    tools[name].mkdir()
    fake = tools[name] / "python3"
    fake.write_text(
        f"#!{sys.executable}\nimport sys\ncode = sys.stdin.read()\nsys.argv = sys.argv[2:]\n"
        f"exec({hidden!r} + code, {{'__name__': '__main__'}})\n",
        encoding="utf-8",
    )
    fake.chmod(0o755)


def check(label, expected):
    read = {"product": NodeSettings.features()["node_pairing_v2"]}
    for name, folder in tools.items():
        environment = {**os.environ, "PATH": f"{folder}:{os.environ['PATH']}"}
        command = ["bash", "-c", function + "mac_pairing_enabled"]
        read[name] = subprocess.run(command, check=False, env=environment).returncode == 0
    print(f"{label}: {read} expected={expected}")
    if set(read.values()) != {expected}:
        sys.exit(f"FAIL: {label}")


for label, text, expected in cases:
    config.unlink(missing_ok=True)
    if text is not None:
        config.write_bytes(text.encode())
    check(label, expected)
config.unlink()
config.symlink_to(source / "nothing")
check("link to nothing", False)
config.unlink()
if os.geteuid():
    config.write_text("[features]\nnode_pairing_v2 = false\n", encoding="utf-8")
    config.parent.chmod(0)
    try:
        check("folder that cannot be searched", False)
    finally:
        config.parent.chmod(0o700)
    config.unlink()
config.parent.rmdir()
config.parent.symlink_to(source / "nothing")
check("folder that is a link to nothing", False)
PYTHON
if shell=$(command -v pwsh); then
    POWERSHELL_TELEMETRY_OPTOUT=1 "$shell" -NoProfile -File tests/windows/install-node.tests.ps1 -SshConsentOnly 2>&1 |
        tee "$RUN_EVIDENCE/windows.log"
fi
finish_run
