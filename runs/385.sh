#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# Proves the shipped default of [features] node_pairing_v2: on until the user writes otherwise.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 385 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source dreamference install.sh
cd "$fixture/source"
# The two package __init__ files are stubbed, so no installed package is needed (Python 3.11+).
HOME="$fixture/home" python3 -I - "$fixture/source" <<'PYTHON' 2>&1 | tee "$RUN_EVIDENCE/switch.log"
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
for label, text, expected in cases:
    config.unlink(missing_ok=True)
    if text is not None:
        config.write_text(text, encoding="utf-8")
    product = NodeSettings.features()["node_pairing_v2"]
    mac = subprocess.run(["bash", "-c", function + "mac_pairing_enabled"], check=False).returncode == 0
    print(f"{label}: product={product} mac-installer={mac} expected={expected}")
    if (product, mac) != (expected, expected):
        sys.exit(f"FAIL: {label}")
PYTHON
finish_run
