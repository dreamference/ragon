#!/usr/bin/env bash
# Would macOS let a user open this app (docs/dev/macos-signing.md)?
#
#   scripts/macos/assess_app.sh <Ragon.app>
#
# Passes only when the bundle's signature verifies, everything inside it included, and Gatekeeper's
# assessment accepts it: a Developer ID signature that has been notarised. An ad-hoc signed build
# fails. A machine with assessments switched off accepts anything, so that fails too.
set -euo pipefail

app="${1:?Usage: assess_app.sh <Ragon.app>}"
codesign --verify --deep --strict --verbose=2 "$app"
verdict="$(spctl --assess --type execute -vv "$app" 2>&1)" || { echo "$verdict" >&2; exit 1; }
echo "$verdict"
if [[ "$verdict" == *"security disabled"* ]]; then
    echo "Gatekeeper assessments are switched off on this machine: nothing was checked." >&2
    exit 1
fi
