#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific kit=none
# covers: the installer reads node_pairing_v2 with the ragon it installed, so which python3 a Mac has, or none,
# does not matter. Against a temporary home and a stand-in for that ragon. Changes nothing on the Mac.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4875 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

reader=$(sed -n '/^mac_pairing_enabled() {$/,/^}$/p' "$RUN_REPO/install.sh")
[[ -n $reader ]] || exit 1
mkdir -p "$fixture/mac/bin" "$fixture/no-python"
printf '#!/bin/sh\nexit 127\n' > "$fixture/no-python/python3"
chmod 755 "$fixture/no-python/python3"
checked=0
check() { # NAME EXPECTED ANSWER EXIT-CODE
    local read=off
    printf '#!/bin/sh\n[ "$1 $2" = "node features" ] || exit 9\necho '"'%s'"'\nexit %s\n' "$3" "$4" > "$fixture/mac/bin/ragon"
    chmod 755 "$fixture/mac/bin/ragon"
    # The python3 on this PATH does not run.
    if HOME="$fixture" MAC_PREFIX="$fixture/mac" PATH="$fixture/no-python:/usr/bin:/bin" /bin/bash -c "$reader
mac_pairing_enabled"; then read=on; fi
    printf '%s: read as %s\n' "$1" "$read"
    [[ $read == "$2" ]] || { printf 'expected %s\n' "$2" >&2; return 1; }
    checked=$((checked + 1))
}
check 'on' on '{"node_pairing_v2": true}' 0 || exit 1
check 'off' off '{"node_pairing_v2": false}' 0 || exit 1
check 'on, then an error' off '{"node_pairing_v2": true}' 1 || exit 1
check 'a release that does not know the command' off 'Usage: ragon node' 2 || exit 1
[[ $checked == 4 ]] || exit 1
finish_run
