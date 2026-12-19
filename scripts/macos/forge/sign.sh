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
# On a retry forgejo.sha256 describes the last signature. Save the build manifest
# once, before codesign can change the binary, and never write through either manifest.
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    scratch="$out"
    echo "+ preserve the build checksum once as $out/forgejo.unsigned.sha256"
else
    out="$(cd -- "$out" && pwd -P)"
    manifest="$out/forgejo.sha256"
    unsigned="$out/forgejo.unsigned.sha256"
    if [[ -L "$manifest" || ( -e "$manifest" && ! -f "$manifest" ) ||
          -L "$unsigned" || ( -e "$unsigned" && ! -f "$unsigned" ) ]]; then
        echo "forge checksum must be a regular file" >&2
        exit 1
    fi
    scratch="$(mktemp -d "$out/.forge-sign.XXXXXXXX")"
    trap 'rm -rf -- "$scratch"' EXIT
    # Sign a private copy so a verification failure leaves the previous binary and sum together.
    # macOS's `ln -P` follows a symbolic link, so the binary is checked before and after the link.
    if [[ -L "$out/forgejo" || ! -f "$out/forgejo" ]]; then
        echo "forge binary must be a regular file" >&2
        exit 1
    fi
    ln -P "$out/forgejo" "$scratch/input"
    # A bare `[[ ]]` does not trip `set -e` on macOS's bash 3.2, so the check carries its own exit.
    if [[ ! -f "$scratch/input" || -L "$scratch/input" ]]; then
        echo "forge binary must be a regular file" >&2
        exit 1
    fi
    cp -p "$scratch/input" "$scratch/forgejo"
    if [[ ! -e "$unsigned" ]]; then
        # Pin the build manifest while comparing it to the known, fixed-size checksum record.
        ln -P "$manifest" "$scratch/build-sum"
        if [[ ! -f "$scratch/build-sum" || -L "$scratch/build-sum" ]]; then
            echo "forge checksum must be a regular file" >&2
            exit 1
        fi
        (cd "$scratch" && shasum -a 256 forgejo > forgejo.unsigned.sha256)
        cmp "$scratch/build-sum" "$scratch/forgejo.unsigned.sha256"
        ln "$scratch/forgejo.unsigned.sha256" "$out/"
    fi
fi
requirement="anchor apple generic and certificate leaf[subject.OU] = \"${APPLE_TEAM_ID:-TEAMID}\""
step codesign --force --sign "${MAC_SIGN_IDENTITY:-IDENTITY}" --keychain "${MAC_SIGN_KEYCHAIN:-KEYCHAIN}" \
    --timestamp --options runtime "$scratch/forgejo"
step codesign --verify --strict --verbose=2 -R="$requirement" "$scratch/forgejo"
if [[ "${DRY_RUN:-0}" == "1" ]]; then
    echo "+ shasum -a 256 $out/forgejo > $out/forgejo.sha256"
else
    (cd "$scratch" && shasum -a 256 forgejo > forgejo.sha256 && shasum -a 256 -c forgejo.sha256 > /dev/null)
fi
step ditto -c -k --keepParent "$scratch/forgejo" "$scratch/forgejo.zip"
if [[ "${DRY_RUN:-0}" != "1" ]]; then
    mv -f "$scratch/forgejo" "$scratch/forgejo.sha256" "$scratch/forgejo.zip" "$out/"
fi
step "$here/../notarize.sh" "$out/forgejo.zip"
