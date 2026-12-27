#!/bin/bash
# Run script for tracker #4747.
# est_minutes=1 needs=none platform=linux scope=shared kit=none
# platform-specific: Linux on AMD Strix Halo. Runs on any Linux: the machine is a made-up /sys and
# /proc in a temporary folder, and nothing is installed or started outside temporary folders.
# For each carve-out, the platform check, the installer's own memory rule and the planner must
# agree: what is called a node starts at least one session, and nothing smaller is recommended.
set -u
cd "$(dirname "$0")/.." || exit 1
python="${RAGON_TEST_PYTHON:-python3}"
head="${RUN_HEAD:-$(git rev-parse HEAD)}"
export PYTHONDONTWRITEBYTECODE=1
work="$(mktemp -d)" || exit 1
trap 'rm -rf "$work"' EXIT
result=PASS
mkdir -p "$work/drm/card0/device"
echo 0x1002 > "$work/drm/card0/device/vendor"
echo 0 > "$work/drm/card0/device/mem_info_gtt_total"
: > "$work/cmdline"
# The installer's constants and strix_memory_facts, as they stand in install.sh.
{ echo 'say() { echo "$@"; }'; sed -n '/^STRIX_[A-Z_]*=/p; /^strix_memory_facts() {$/,/^}$/p' install.sh; } > "$work/rule.sh"
# carve-out GiB, RAM left to Linux GiB, the tier expected
while read -r vram ram want; do
    echo $((vram << 30)) > "$work/drm/card0/device/mem_info_vram_total"
    echo "MemTotal: $((ram << 20)) kB" > "$work/meminfo"
    shell="$(RAGON_DRM_DIR="$work/drm" RAGON_MEMINFO="$work/meminfo" RAGON_CMDLINE="$work/cmdline" \
        bash -c '. "$1"; strix_memory_facts >/dev/null; echo "$STRIX_TIER"; echo "$STRIX_WHY" >&2' _ "$work/rule.sh" 2> "$work/why")"
    server="$("$python" - "$vram" "$ram" <<'PY'
import sys
from dreamference.hardware import gpu_platform as g
vram, ram = (int(x) << 30 for x in sys.argv[1:])
tier, text = g.strix_memory_verdict(g.StrixHaloMemory(vram_total=vram, mem_total=ram))
print(tier or "none", g.strix_paged_plan(vram / 1e9, 10, 32768, 196608)[0], "36-40" in text)
PY
)" || result=FAIL
    read -r tier sessions old_advice <<< "$server"
    ok=yes
    [ "$shell" = "$want" ] && [ "$tier" = "$want" ] && [ "$old_advice" = False ] || ok=no
    [ "$want" = none ] || [ "${sessions:-0}" -ge 1 ] || ok=no
    ! grep -q '36-40' "$work/why" || ok=no
    [ "$ok" = yes ] || result=FAIL
    echo "carve-out $vram GiB, RAM $ram GiB: installer=$shell server=$tier sessions=$sessions expected=$want ok=$ok"
done <<'CASES'
36 26 none
40 22 none
48 76 none
54 70 none
56 68 full
64 20 entry
64 62 full
CASES
# The whole installer with the fit.sh a release ships: 64 GB ends as a client by default and is refused
# as a named node; 128 GB is a node. A stand-in release and root tools, in the tests' own folders.
installs="$("$python" -m pytest -q -p no:cacheprovider tests/test_release_install.py \
    -k "64_gb_strix_halo or 128_gb_strix_halo" 2>&1)" || result=FAIL
echo "$installs"
grep -q '^3 passed' <<< "$installs" || result=FAIL
echo "RUN-RESULT issue=4747 result=$result platform=linux head=$head needs=none"
[ "$result" = PASS ]
