#!/usr/bin/env bash
# est_minutes=2 needs=none platform=mac scope=platform-specific tools=python3.11
# covers: ragon node id and ragon node authorize, which pairing with a Mac runs there, let four keys in with ssh's bare
# PATH. With these keys the forced command answers the advisor's four setup requests for stages 0, 1 and 2, through a
# real sshd (own port, own keys, own home folder) with the ragon of the kit. A paired key that is no member of the setup,
# a stage that is down and any other request get what they should. The Mac's own node, keys and home are not touched.
# Not covered: a real stage and its model (runs/92.sh).
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 2961 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_kit || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
prepare_run_python > /dev/null || exit 1
ragon=$RUN_KIT/bin/ragon
[[ -x $ragon ]] || ragon=$RUN_KIT/ragon
[[ -x $ragon ]] || { printf 'No ragon in RUN_KIT\n' >&2; exit 1; }
mkdir -p "$fixture/prefix/bin" "$fixture/prefix/engine/bin" "$fixture/home/.ssh" "$fixture/sshd"
cp "$ragon" "$fixture/prefix/bin/ragon"
PYTHONPATH="$RUN_REPO" python3 "$RUN_REPO/runs/2961.py" "$fixture" "$RUN_REPO" 2>&1 |
    tee "$RUN_EVIDENCE/answers.log"
finish_run
