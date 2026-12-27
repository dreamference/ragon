#!/usr/bin/env bash
# est_minutes=3 needs=none platform=mac scope=platform-specific kit=none
# covers: The Homebrew channel: the formula the release publisher prints, installed, started, upgraded and removed with a real Homebrew.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 900 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Darwin ]] || exit 1
printf '%s\n' 'Not shown: the public tap (#4892, token #4891), the WinGet request (#945), the live marketplace upload (#4814).'
# Bash 3.2 does not stop on a failed [[ ]], so each assertion names its failure.
fail() { printf 'FAIL: %s\n' "$*"; exit 1; }

previous=0.9.11
version=0.9.11.1
publisher=$RUN_REPO/scripts/publish_homebrew.sh
[[ -f $publisher ]] || fail 'this build has no Homebrew publisher'

# Without its token the release step says so and does not fail the release.
notice=$(env -u HOMEBREW_TAP_TOKEN bash "$publisher") || fail 'a missing token fails the release'
[[ $notice == '::notice::Skipping Homebrew publish: HOMEBREW_TAP_TOKEN is not set.' ]] || fail "no clear line for a missing token: $notice"

awk '!/^#/ && NF {print "ragon-release " $1 " " $2}' "$RUN_REPO/ragon-rs/release-signing.pub" > "$fixture/trusted"
for release in "$previous" "$version"; do
    mkdir "$fixture/$release" || exit 1
    for file in SHA256SUMS SHA256SUMS.sig; do
        curl -fsSL --retry 3 --max-time 120 -o "$fixture/$release/$file" \
            "https://github.com/dreamference/ragon/releases/download/v$release/$file" || fail "no $file of v$release"
    done
    ssh-keygen -Y verify -f "$fixture/trusted" -I ragon-release -n ragon-release \
        -s "$fixture/$release/SHA256SUMS.sig" < "$fixture/$release/SHA256SUMS" || fail "bad signature of v$release"
    bash "$publisher" --formula "$release" "$fixture/$release/SHA256SUMS" > "$fixture/$release/ragon.rb" || fail "no formula for v$release"
done

# A Homebrew of this run's own: the Mac's Homebrew and the user's files are not touched. It lies in the
# run's work folder, because Homebrew's build sandbox refuses a prefix below the temporary folder.
cleanup_run() { rm -rf -- "${own:?}"; }
own=$(mktemp -d "$PWD/homebrew.XXXXXX") || exit 1
mkdir "$own/brew" "$own/home" "$own/cache" "$own/tmp" || exit 1
curl -fsSL --retry 3 --max-time 300 https://github.com/Homebrew/brew/archive/refs/tags/7.0.22.tar.gz > "$fixture/brew.tar.gz" || fail 'Homebrew could not be fetched'
tar xzf "$fixture/brew.tar.gz" --strip-components 1 -C "$own/brew" || exit 1
brew() {
    env -i HOME="$own/home" PATH=/usr/bin:/bin:/usr/sbin:/sbin TMPDIR="$own/tmp" \
        HOMEBREW_CACHE="$own/cache" HOMEBREW_TEMP="$own/tmp" HOMEBREW_NO_AUTO_UPDATE=1 \
        HOMEBREW_NO_ANALYTICS=1 HOMEBREW_NO_ENV_HINTS=1 HOMEBREW_NO_REQUIRE_TAP_TRUST=1 \
        "$own/brew/bin/brew" "$@"
}
ragon() {
    env -i HOME="$own/home" PATH=/usr/bin:/bin CODEX_HOME="$own/home/.codex" "$own/brew/bin/ragon" "$@"
}
expect_version() {
    local installed
    installed=$(ragon --version) || fail 'the installed ragon does not start'
    printf 'installed: %s\n' "$installed"
    [[ " $installed " == *" $1 "* ]] || fail "expected $1, got $installed"
}
brew tap-new --no-git ragon/local > "$RUN_EVIDENCE/brew-tap.log" 2>&1 || fail 'no local tap'
formula=$(brew --repository ragon/local)/Formula/ragon.rb
package=ragon/local/ragon

# Checksums that are not the signed ones must not install.
sed -E 's/^([[:space:]]+sha256 )"[0-9a-f]{64}"/\1"'"$(printf '0%.0s' {1..64})"'"/' "$fixture/$previous/ragon.rb" > "$formula"
if brew install --formula "$package" > "$RUN_EVIDENCE/brew-tampered.log" 2>&1; then fail 'a wrong checksum installed'; fi
grep -qiE 'sha-?256|checksum' "$RUN_EVIDENCE/brew-tampered.log" || fail 'the refusal is not about the checksum'

cp "$fixture/$previous/ragon.rb" "$formula" || exit 1
brew install --formula "$package" > "$RUN_EVIDENCE/brew-install.log" 2>&1 || fail 'brew install'
expect_version "$previous"
cp "$fixture/$version/ragon.rb" "$formula" || exit 1
brew upgrade --formula "$package" > "$RUN_EVIDENCE/brew-upgrade.log" 2>&1 || fail 'brew upgrade'
expect_version "$version"
brew test "$package" > "$RUN_EVIDENCE/brew-test.log" 2>&1 || fail 'brew test'
brew uninstall --formula "$package" > "$RUN_EVIDENCE/brew-uninstall.log" 2>&1 || fail 'brew uninstall'
for name in ragon ragon-code ragon-search ragon-fetch; do
    [[ ! -e $own/brew/bin/$name && ! -L $own/brew/bin/$name ]] || fail "$name left behind"
done
left=$(brew list --formula --versions) || exit 1
[[ -z $left ]] || fail "formula left: $left"
printf 'removed: no Ragon command or formula left\n'
finish_run
