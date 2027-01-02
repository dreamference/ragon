#!/usr/bin/env bash
# est_minutes=20 needs=model platform=linux scope=shared tools=node,npm,python3.11,dpkg-deb,sha256sum
# Needs the candidate desktop package for RUN_HEAD, and its resident ragon-engine HTTP port. The app under test is
# unpacked from that .deb: RAGON_RELEASE_DEB, which a release's proof gives (scripts/desktop_ask_release_gate.py),
# or the kit's only ragon_*.deb.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 6896 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
require_linux || exit 1
require_kit || exit 1
: "${RAGON_E2E_ENGINE_PORT:?set the candidate engine loopback port}"

packages=("${RAGON_RELEASE_DEB:-}")
if [[ -z ${packages[0]} ]]; then
    mapfile -t packages < <(find "$RUN_KIT" -name 'ragon_*.deb')
fi
[[ ${#packages[@]} == 1 && -f ${packages[0]} ]] ||
    block_run 'set RAGON_RELEASE_DEB, or use a kit with exactly one ragon_*.deb'
cp -- "${packages[0]}" "$fixture/candidate.deb"
dpkg-deb -x "$fixture/candidate.deb" "$fixture/candidate"
{
    printf 'head=%s\npackage=%s\n' "$RUN_HEAD" "$(basename "${packages[0]}")"
    printf 'sha256=%s\n' "$(sha256sum < "$fixture/candidate.deb" | cut -d' ' -f1)"
    printf 'version=%s\n' "$(dpkg-deb -f "$fixture/candidate.deb" Version)"
    printf 'architecture=%s\n' "$(dpkg-deb -f "$fixture/candidate.deb" Architecture)"
    printf 'node=%s\nnpm=%s\npython=%s\n' "$(node --version)" "$(npm --version)" "$("$RUN_PYTHON" --version)"
} | tee "$RUN_EVIDENCE/candidate.txt"
RUN_KIT="$fixture/candidate/usr/lib/ragon"

copy_source desktop dreamference ragon-rs/web scripts/qa
prepare_run_python
export RAGON_E2E_ACCOUNTS_PYTHON="$RUN_PYTHON"
export PYTHONPATH="$fixture/source"
prepare_linux_desktop
test -x "$(dirname "$RAGON_GATE_APP")/resources/ragon"
unset RAGON_BIN
export RAGON_REAL_E2E=1 RAGON_REQUIRE_REAL=1 RAGON_E2E_CANDIDATE_MODEL=1
run_playwright ask 2 'node-chat\.e2e\.ts$' --grep 'candidate model'
run_playwright restart 3 'real-app-restart\.e2e\.ts$'
run_playwright approvals 3 'real-gate-approval\.e2e\.ts$'
finish_run
