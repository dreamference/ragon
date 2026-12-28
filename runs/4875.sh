#!/bin/bash
# est_minutes=1 needs=none platform=mac scope=platform-specific kit=none
# Run script for tracker #4875: the installer's reader of node_pairing_v2 with the python3 a Mac node
# install has (the system's PATH), against a temporary home. Changes nothing.
set -u
cd "${RUN_REPO:-$(dirname "$0")/..}" || exit 1
result=PASS
platform="$(uname -s | tr '[:upper:]' '[:lower:]')"
[ "$platform" != darwin ] || platform=mac
head="${RUN_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}"
reader="$(sed -n '/^mac_pairing_enabled() {$/,/^}$/p' install.sh)"
home="$(mktemp -d)" || exit 1
mkdir -p "$home/.config/dreamference"
for value in true false; do
    printf '[features]\nnode_pairing_v2 = %s\n' "$value" > "$home/.config/dreamference/config.toml"
    read=false
    HOME="$home" PATH=/usr/bin:/bin:/usr/sbin:/sbin bash -c "$reader
mac_pairing_enabled" && read=true
    [ "$read" = "$value" ] || { echo "node_pairing_v2 = $value was read as $read"; result=FAIL; }
done
rm -rf "$home"
echo "RUN-RESULT issue=4875 result=$result platform=$platform head=$head needs=none"
[ "$result" = PASS ]
