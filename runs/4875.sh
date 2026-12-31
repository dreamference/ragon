#!/usr/bin/env bash
# est_minutes=1 needs=none platform=mac scope=platform-specific kit=none
# covers: the installer reads node_pairing_v2 with the python3 a Mac node has on the system's PATH, which has no
# tomllib, against a temporary home. Changes nothing on the Mac.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4875 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

reader=$(sed -n '/^mac_pairing_enabled() {$/,/^}$/p' "$RUN_REPO/install.sh")
[[ -n $reader ]] || exit 1
config=$fixture/home/.config/dreamference/config.toml
mkdir -p "$(dirname "$config")"
checked=0
check() { # NAME EXPECTED CONFIG
    local read=off
    printf "$3" > "$config" || return 1
    if HOME="$fixture/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin bash -c "$reader
mac_pairing_enabled"; then read=on; fi
    printf '%s: read as %s\n' "$1" "$read"
    [[ $read == "$2" ]] || { printf 'expected %s\n' "$2" >&2; return 1; }
    checked=$((checked + 1))
}
PATH=/usr/bin:/bin:/usr/sbin:/sbin python3 -c 'import sys; print("python3", sys.version.split()[0])'
check 'on' on '[features]\nnode_pairing_v2 = true\n' || exit 1
check 'off' off '[features]\nnode_pairing_v2 = false\n' || exit 1
check 'after a string that ends in a quote' on \
    'note = """ends with a quote""""\n[features]\nnode_pairing_v2 = true\n[other]\nlabel = "other"\n' || exit 1
check 'opted out after a string that ends in a quote' off \
    'note = """ends with a quote""""\n[features]\nnode_pairing_v2 = false\n[other]\nlabel = "other"\n' || exit 1
check 'opt-out only inside a string' on 'x = """\n[features]\nnode_pairing_v2 = false\n"""\n' || exit 1
check 'broken further down' off '[features]\nnode_pairing_v2 = true\n[broken\n' || exit 1
# Only the reader for a Python without tomllib says off here; tomllib knows this spelling. So a Mac whose
# python3 has tomllib fails this run instead of passing it with the other reader.
check 'another spelling, no tomllib' off 'features.node_pairing_v2 = true\n' || exit 1
[[ $checked == 7 ]] || exit 1
finish_run
