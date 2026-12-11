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
step ditto -c -k --keepParent "$out/forgejo" "$out/forgejo.zip"
step "$here/../notarize.sh" "$out/forgejo.zip"

# The reproducibility gate checks the unsigned builds. Publish the digest of
# the executable actually shipped after codesign has modified it.
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ generate and verify forgejo.sha256 for the signed executable"
else
    (
        cd "$out"
        digest=$(mktemp .forgejo.sha256.XXXXXXXX)
        trap 'rm -f -- "$digest"' EXIT
        shasum -a 256 forgejo > "$digest"
        shasum -a 256 -c "$digest"
        mv -f "$digest" forgejo.sha256
    )
fi
