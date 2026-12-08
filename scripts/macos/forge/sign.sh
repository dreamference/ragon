#!/usr/bin/env bash
# Signs the forge binary with the Developer ID and the hardened runtime and notarises it, the same
# way the node's other binaries are (docs/dev/macos-signing.md, M2):
#
#   scripts/macos/forge/sign.sh <out dir>                  DRY_RUN=1 prints the steps only
#
# Needs MAC_SIGN_IDENTITY, MAC_SIGN_KEYCHAIN, APPLE_TEAM_ID (scripts/macos/import_identity.sh) and
# the notary key (scripts/macos/notarize.sh). No entitlements: the forge runs no JIT. A bare binary
# cannot be stapled, so the notary ticket is looked up online by Gatekeeper; the zip is what the
# release ships next to the node's other signed binaries.
set -euo pipefail
. "$(dirname "${BASH_SOURCE[0]}")/common.sh"
out="${1:?out dir}"
if [[ "${DRY_RUN:-0}" != "1" ]]; then
    : "${MAC_SIGN_IDENTITY:?}" "${MAC_SIGN_KEYCHAIN:?}" "${APPLE_TEAM_ID:?}"
fi
requirement="anchor apple generic and certificate leaf[subject.OU] = \"${APPLE_TEAM_ID:-TEAMID}\""
step codesign --force --sign "${MAC_SIGN_IDENTITY:-IDENTITY}" --keychain "${MAC_SIGN_KEYCHAIN:-KEYCHAIN}" \
    --timestamp --options runtime "$out/forgejo"
step codesign --verify --strict --verbose=2 -R="$requirement" "$out/forgejo"
# build.sh wrote forgejo.sha256 before signing; codesign --force rewrites the binary, so that sum no
# longer verifies the shipped file. Keep it as forgejo.unsigned.sha256 (reproduce.sh compares the
# unsigned builds) and publish the sum of the signed binary under the name a verifier reads.
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ mv $out/forgejo.sha256 $out/forgejo.unsigned.sha256"
    echo "+ shasum -a 256 $out/forgejo > $out/forgejo.sha256"
else
    [[ -f "$out/forgejo.sha256" ]] && mv "$out/forgejo.sha256" "$out/forgejo.unsigned.sha256"
    (cd "$out" && shasum -a 256 forgejo > forgejo.sha256)
    (cd "$out" && shasum -a 256 -c forgejo.sha256 > /dev/null)
fi
step ditto -c -k --keepParent "$out/forgejo" "$out/forgejo.zip"
step "$here/../notarize.sh" "$out/forgejo.zip"
