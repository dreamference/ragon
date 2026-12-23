#!/usr/bin/env bash
# Open the app of a dmg as a browser's download: with macOS's quarantine mark on it.
#
#   scripts/macos/open_quarantined.sh <dmg> refused|opens
#
# opens:   Gatekeeper accepts the marked app and its audit session passes (a notarised build).
# refused: Gatekeeper refuses it and opening it starts nothing; the same copy without the mark must
#          start, so the mark, and nothing else, is what stopped it (an ad-hoc signed build).
# "Opening" is `open`, a double click's path: macOS runs a marked app's binary when it is started by
# its path, so only this launch shows what a person with a downloaded dmg meets.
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

# Whether opening the app as a double click does runs it. What it made is stopped again. A process of
# the app alone says nothing: macOS holds one while Gatekeeper asks. Its helper processes are made by
# the app's own code, so they show that it ran.
opens_from_finder() {
    local ran=false opener left
    # A marked app that does run is moved first, so the folder is not part of either pattern.
    ! pgrep -f 'Ragon.app/Contents/' > /dev/null || fail "a Ragon.app is running before the open"
    # In the background: where Gatekeeper shows its dialog, `open` waits for somebody to answer it.
    open -n "$app" > "$work/open.log" 2>&1 &
    opener=$!
    for _ in $(seq 1 "${OPEN_WAIT_S:-30}"); do
        if pgrep -f 'Ragon.app/Contents/Frameworks/Ragon Helper' > /dev/null; then
            ran=true
            break
        fi
        sleep 1
    done
    cat "$work/open.log"
    ps -ax -o pid,stat,command | grep '[R]agon.app/Contents/' | cut -c1-200 || true
    kill "$opener" 2>/dev/null || true
    # The dialog goes with its process, which macOS starts again when it is next needed.
    killall CoreServicesUIAgent 2>/dev/null || true
    left="$(pgrep -f 'Ragon.app/Contents/')" || true
    # shellcheck disable=SC2086
    [[ -z "$left" ]] || kill -9 $left 2>/dev/null || true
    sleep 2
    [[ "$ran" == true ]]
}
# The app's audit session. Its own ::error:: lines are a result here, not this step's failure.
session() {
    local status=0
    BUNDLED=true "$here/audit_session.sh" "$app" > "$work/session.log" 2>&1 || status=$?
    sed 's/^::/  ::/' "$work/session.log"
    return "$status"
}

accepted=true
"$here/assess_app.sh" "$app" 2>&1 || accepted=false
echo "Gatekeeper accepts the marked app: $accepted"

if [[ "$expected" == opens ]]; then
    [[ "$accepted" == true ]] || fail "Gatekeeper refuses the app of a downloaded dmg"
    status=0
    session || status=$?
    [[ "$status" -eq 0 ]] || fail "the app of a downloaded dmg did not open (exit $status)"
    echo "The downloaded app opens."
    exit 0
fi
[[ "$accepted" == false ]] || fail "Gatekeeper accepted an app that is not notarised"
! opens_from_finder || fail "a marked app that is not notarised opened"
xattr -dr com.apple.quarantine "$app"
opens_from_finder || fail "the app does not open without the mark either: the refusal proves nothing"
session || fail "the app does not start without the mark either: the refusal proves nothing"
echo "The downloaded app is refused, and only for its mark."
