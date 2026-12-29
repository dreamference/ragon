#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific tools=python3.11
# covers: ragon node pair from one Mac to another and back, each over a real ssh login whose PATH leads to no ragon; the
# paired key then asks for node operations and for nothing else. Both Macs are this one: each has its own home folder,
# keys, sshd and folder of the installed program, and only the path of that folder is another than on an installed Mac
# (/usr/local/lib/ragon needs root). This Mac's own node, keys and home are not touched; a node that it has is kept out of
# the run (runs/apart.bash).
# Not covered: the first login with a password, and two machines (runs/92.sh).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5190 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
select_run_python || exit 1
ragon=$RUN_KIT/bin/ragon
[[ -x $ragon ]] || ragon=$RUN_KIT/ragon
[[ -x $ragon ]] || { printf 'No ragon in RUN_KIT\n' >&2; exit 1; }
source "$RUN_REPO/runs/apart.bash"
"$RUN_PYTHON" "$RUN_REPO/runs/5190.py" "$fixture" "$ragon" "${apart[@]}" 2>&1 | tee "$RUN_EVIDENCE/pairing.log"
finish_run
