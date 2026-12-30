#!/usr/bin/env bash
# est_minutes=8 needs=clean-install platform=mac scope=platform-specific
# Use a clean throwaway Mac with RUN_DISPOSABLE_MAC=1 and a staged native kit.
# Run as root. The guest supplies its normal pmset; no model is started.
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}"
# shellcheck source=runs/common.bash
source "$RUN_REPO/runs/common.bash"
blocked() {
    printf 'BLOCKED issue=4913 needs=%s\n' "$1"
    exit 75
}
[[ ${RUN_PLATFORM:-} == mac && $(uname -s) == Darwin ]] || blocked 'native Mac'
[[ ${RUN_DISPOSABLE_MAC:-} == 1 && $EUID == 0 ]] || blocked 'root in a throwaway Mac guest'
[[ -n ${RUN_KIT:-} ]] || blocked 'native kit'
select_run_python || blocked 'Python 3.11'
state='/Library/Application Support/Ragon'
[[ ! -e $state && ! -L $state ]] || blocked 'guest with no Ragon node state'
[[ ! -e /Library/LaunchDaemons/ai.dreamference.ragon-node.plist ]] || blocked 'guest with no installed Ragon node'

start_run 4913 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=clean-install'
require_kit
ragon="$RUN_KIT/bin/ragon"
[[ -x $ragon ]]
"$RUN_PYTHON" "$RUN_REPO/runs/4913.py" "$ragon" "$RUN_EVIDENCE" "$state"
finish_run
