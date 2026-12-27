#!/bin/bash
# est_minutes=3
# Issue #943: brew install, start, upgrade and remove of the terminal client, with no person involved.
# Runs on any Mac. Homebrew is unpacked into a private folder under HOME, so the machine's own
# Homebrew (if any) and the user's files are not touched; everything is removed at the end.
# The tap is a local one holding the formula the release publisher prints for two published releases.
# It does not cover the public tap (needs the tap token) or the self-update guidance (needs 0.9.12).
set -euo pipefail
previous=${PREVIOUS:-0.9.11}
version=${VERSION:-0.9.11.1}
root=$(cd "$(dirname "$0")/.." && pwd)
head=${HEAD_SHA:-$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)}
platform="macos-$(uname -m)"
result=FAIL
work=$(mktemp -d "$HOME/ragon-943.XXXXXX")
# The bash of macOS (3.2) does not stop on a failed [[ ]], so every assertion names its failure.
fail() { echo "FAIL: $*"; exit 1; }
cleanup() {
    rm -rf "$work"
    echo "RUN-RESULT issue=943 result=$result platform=$platform head=$head needs=clean-install"
}
trap cleanup EXIT
[[ $(uname -s) == Darwin ]] || fail "needs a Mac"
sw_vers
awk '!/^#/ && NF {print "ragon-release " $1 " " $2}' "$root/ragon-rs/release-signing.pub" > "$work/trusted"
for release in "$previous" "$version"; do
    mkdir "$work/$release"
    for file in SHA256SUMS SHA256SUMS.sig; do
        curl -fsSL --max-time 120 -o "$work/$release/$file" \
            "https://github.com/dreamference/ragon/releases/download/v$release/$file"
    done
    ssh-keygen -Y verify -f "$work/trusted" -I ragon-release -n ragon-release \
        -s "$work/$release/SHA256SUMS.sig" < "$work/$release/SHA256SUMS"
    bash "$root/scripts/publish_homebrew.sh" --formula "$release" "$work/$release/SHA256SUMS" \
        > "$work/$release/ragon.rb"
done

mkdir -p "$work/brew" "$work/home" "$work/cache" "$work/tmp"
curl -fsSL --max-time 300 https://github.com/Homebrew/brew/tarball/main | tar xz --strip-components 1 -C "$work/brew"
# A clean environment: no variable of the caller's Homebrew or Ragon reaches the run.
brew() {
    env -i HOME="$work/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="$work/tmp" \
        HOMEBREW_CACHE="$work/cache" HOMEBREW_TEMP="$work/tmp" HOMEBREW_NO_AUTO_UPDATE=1 \
        HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_ENV_HINTS=1 \
        HOMEBREW_NO_REQUIRE_TAP_TRUST=1 "$work/brew/bin/brew" "$@"
}
ragon() {
    env -i HOME="$work/home" PATH=/usr/bin:/bin CODEX_HOME="$work/home/.codex" "$work/brew/bin/ragon" "$@"
}
brew --version
brew tap-new --no-git ragon/local > /dev/null
formula=$(brew --repository ragon/local)/Formula/ragon.rb
package=ragon/local/ragon

# Red half: a formula whose checksums differ from the signed sums must not install.
sed -E 's/^([[:space:]]+sha256 )"[0-9a-f]{64}"/\1"'"$(printf '0%.0s' {1..64})"'"/' \
    "$work/$previous/ragon.rb" > "$formula"
if brew install --formula "$package" > "$work/tampered.log" 2>&1; then
    echo "FAIL: a wrong checksum installed"; exit 1
fi
grep -iE 'sha-?256|checksum' "$work/tampered.log" | head -3

cp "$work/$previous/ragon.rb" "$formula"
brew install --formula "$package"
installed=$(ragon --version); echo "installed: $installed"
[[ " $installed " == *" $previous "* ]] || fail "expected $previous after install"
ragon --help > /dev/null

cp "$work/$version/ragon.rb" "$formula"
brew upgrade --formula "$package"
installed=$(ragon --version); echo "upgraded: $installed"
[[ " $installed " == *" $version "* ]] || fail "expected $version after upgrade"
ragon --help > /dev/null
brew test "$package"

brew uninstall --formula "$package"
for name in ragon ragon-code ragon-search ragon-fetch; do
    [[ ! -e "$work/brew/bin/$name" && ! -L "$work/brew/bin/$name" ]] || fail "$name left behind"
done
left=$(brew list --formula --versions)
[[ -z $left ]] || fail "formula left: $left"
echo "removed: no Ragon command or formula left"
result=PASS
