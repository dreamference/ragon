#!/usr/bin/env bash
# Open the app of a dmg as a browser's download: with macOS's quarantine mark on it.
#
#   scripts/macos/open_quarantined.sh <dmg> refused|opens
#
# opens:   Gatekeeper accepts the marked app and its audit session passes (a notarised build).
# refused: Gatekeeper refuses it and it does not start; the same copy without the mark must start, so
#          the mark, and nothing else, is what stopped it (an ad-hoc signed build).
set -euo pipefail

usage="Usage: open_quarantined.sh <dmg> refused|opens"
dmg="${1:?$usage}"
expected="${2:?$usage}"
[[ "$expected" == refused || "$expected" == opens ]] || { echo "$usage" >&2; exit 2; }
here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
mount="$work/mount"
mounted=false
finish() {
    [[ "$mounted" == false ]] || hdiutil detach "$mount" || true
    rm -rf "$work"
}
trap finish EXIT
fail() { echo "::error::$*"; exit 1; }

mkdir "$mount" "$work/Applications"
cp "$dmg" "$work/Ragon.dmg"
mark="0081;$(printf '%x' "$(date +%s)");Safari;$(uuidgen)"
xattr -w com.apple.quarantine "$mark" "$work/Ragon.dmg"
hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$work/Ragon.dmg"
mounted=true
app="$work/Applications/Ragon.app"
ditto "$mount/Ragon.app" "$app"
# Finder puts the image's mark on everything it copies out.
xattr -r -w com.apple.quarantine "$mark" "$app"
echo "mark on the app: $(xattr -p com.apple.quarantine "$app/Contents/MacOS/Ragon")"

accepted=true
"$here/assess_app.sh" "$app" 2>&1 || accepted=false
echo "Gatekeeper accepts the marked app: $accepted"
status=0
BUNDLED=true "$here/audit_session.sh" "$app" > "$work/session.log" 2>&1 || status=$?
# The app's own ::error:: lines are a result here, not this step's failure.
sed 's/^::/  ::/' "$work/session.log"

if [[ "$expected" == opens ]]; then
    [[ "$accepted" == true ]] || fail "Gatekeeper refuses the app of a downloaded dmg"
    [[ "$status" -eq 0 ]] || fail "the app of a downloaded dmg did not open (exit $status)"
    echo "The downloaded app opens."
    exit 0
fi
[[ "$accepted" == false ]] || fail "Gatekeeper accepted an app that is not notarised"
grep -q "the bundled ragon ran: false" "$work/session.log" || fail "a marked app that is not notarised opened"
[[ "$status" -ne 0 ]] || fail "a marked app that is not notarised opened"
xattr -dr com.apple.quarantine "$app"
BUNDLED=true "$here/audit_session.sh" "$app" || fail "the app does not start without the mark either: the refusal proves nothing"
echo "The downloaded app is refused, and only for its mark."
