#!/usr/bin/env bash
# Bug #4747: no Strix Halo carve-out is called a node tier that the start's planner then refuses.
# Fixture: carve-outs and RAM as numbers (no GPU, no firmware); the installer and the node gate copies
# of the rule are read from the tree. Shared: pure Python and shell, any Linux or macOS host.
# est_minutes=2
# needs=none
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
head=$(git -C "$root" rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
result=FAIL
finish() {
    echo "RUN-RESULT issue=4747 result=$result platform=$platform head=$head needs=none"
    [[ $result == PASS ]] || exit 1
}
trap finish EXIT
cd "$root"
PYTHONPATH="$root" python3 - <<'EOF'
import re
from pathlib import Path

from dreamference.hardware import gpu_platform as g

GIB = 2**30
# (carve-out GiB, RAM seen by Linux GiB): the 64 GB machine at every carve-out it can set, the
# 128 GB machine at the setting the docs give, a 96 GB machine and the issue's own example.
fixture = [(36, 26), (38, 24), (40, 22), (40, 24), (48, 14), (64, 62.4), (64, 30), (56, 70)]
bad = []
for vram, ram in fixture:
    memory = g.StrixHaloMemory(vram_total=int(vram * GIB), mem_total=int(ram * GIB))
    tier, _ = g.strix_memory_verdict(memory)
    sessions = g.strix_paged_plan(vram * GIB / 1e9, 10, 32768, 196608)[0]
    print(f"carve-out {vram} GiB, RAM {ram} GiB: tier {tier}, planner sessions {sessions}")
    if (tier is not None) != (sessions >= 1):
        bad.append((vram, ram, tier, sessions))
# The installer and the node gate carry their own copy of the floors; they must agree.
for path in ("install.sh", "scripts/amd_linux_node_gate.sh"):
    text = Path(path).read_text(encoding="utf-8")
    for name in ("STRIX_FULL_MIN_VRAM_GB", "STRIX_ENTRY_MIN_VRAM_GB"):
        found = re.search(rf"^{name}=(\d+)", text, re.M)
        if not found or float(found.group(1)) != getattr(g, name):
            bad.append((path, name, found and found.group(1), getattr(g, name)))
print("disagreements:", bad or "none")
raise SystemExit(1 if bad else 0)
EOF
result=PASS
