#!/usr/bin/env bash
# Run after publishing a stable release and verifying the signature on SHA256SUMS.
# With --formula first, print the formula instead: no token, no tap, any published release.
set -euo pipefail

print_formula=false
if [[ "${1:-}" == --formula ]]; then
    print_formula=true
    shift
elif [[ -z "${HOMEBREW_TAP_TOKEN:-}" ]]; then
    echo "::notice::Skipping Homebrew publish: HOMEBREW_TAP_TOKEN is not set."
    exit 0
fi

version="${1:?stable release version}"
sums="${2:?verified SHA256SUMS file}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
    echo "::error::Homebrew requires a stable release version."
    exit 1
fi
mac_clients="$(awk '$2 ~ /^ragon-(aarch64|x86_64)-apple-darwin[.]gz$/ { print $2 }' "$sums")"
if [[ -z "$mac_clients" ]]; then
    if [[ "$print_formula" == true ]]; then
        echo "::error::Release $version has no macOS terminal client." >&2
        exit 1
    fi
    echo "::notice::Skipping Homebrew publish: this release has no macOS terminal client."
    exit 0
fi

release_repo=dreamference/ragon
tap=dreamference/homebrew-tap
tag="v$version"
if [[ "$print_formula" == false ]]; then
    latest="$(GH_TOKEN="${RELEASE_READ_TOKEN:-}" gh api "repos/$release_repo/releases/latest" --jq .tag_name)"
    if [[ "$tag" != "$latest" ]]; then
        echo "::notice::Skipping Homebrew publish: $tag is not GitHub's latest stable release."
        exit 0
    fi
fi

formula="$(mktemp)"
trap 'rm -f "$formula"' EXIT

asset() {
    local filename="$1" indent="$2" digest
    digest="$(awk -v name="$filename" '$2 == name { print $1 }' "$sums")"
    if [[ ! "$digest" =~ ^[0-9a-f]{64}$ ]]; then
        echo "::error::Expected one signed SHA256 checksum for $filename." >&2
        return 1
    fi
    printf '%surl "https://github.com/%s/releases/download/%s/%s", using: NoUnzipCurlDownloadStrategy\n' \
        "$indent" "$release_repo" "$tag" "$filename"
    printf '%ssha256 "%s"\n' "$indent" "$digest"
}

{
    cat <<RUBY
require "shellwords"
require "zlib"

class Ragon < Formula
  desc "Terminal client for a Ragon node"
  homepage "https://github.com/$release_repo"
  version "$version"
  license "AGPL-3.0-or-later"
  depends_on :macos
RUBY
    for arch in arm intel; do
        case "$arch" in
            arm) target=aarch64-apple-darwin ;;
            intel) target=x86_64-apple-darwin ;;
        esac
        printf '\n  on_%s do\n' "$arch"
        asset "ragon-$target.gz" '    '
        # Releases before 0.9.12 have no runner of scheduled automations for a Mac.
        runner="$(awk -v name="ragon-automation-run-one-$target.gz" '$2 == name { print "ragon-automation-run-one" }' "$sums")"
        for name in codex-code-mode-host ragon-search ragon-fetch ragon-code $runner; do
            printf '\n    resource "%s" do\n' "$name"
            asset "$name-$target.gz" '      '
            printf '    end\n'
        done
        printf '  end\n'
    done
    cat <<'RUBY'

  def install
    unpack(Dir["ragon-*.gz"].fetch(0), "ragon")
    resources.each do |archive|
      archive.stage { unpack(Dir["*.gz"].fetch(0), archive.name) }
    end
    bin.install_symlink %w[ragon-search ragon-fetch ragon-code].map { |name| libexec/name }
    (libexec/".ragon-homebrew-managed").write("dreamference/tap/ragon\n")
    (bin/"ragon").write <<~SH
      #!/bin/sh
      if [ -z "${RAGON_CODE_BIN+x}" ]; then
        export RAGON_CODE_BIN=#{(libexec/"ragon-code").to_s.shellescape}
      fi
      exec #{(libexec/"ragon").to_s.shellescape} "$@"
    SH
    (bin/"ragon").chmod 0755
  end

  def unpack(archive, name)
    libexec.mkpath
    executable = libexec/name
    Zlib::GzipReader.open(archive) do |gzip|
      executable.open("wb") { |file| IO.copy_stream(gzip, file) }
    end
    executable.chmod 0755
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/ragon --version")
  end
end
RUBY
} > "$formula"
if [[ "$print_formula" == true ]]; then
    cat "$formula"
    exit 0
fi

# Read the current blob SHA for either the first write or a conditional update.
export GH_TOKEN="$HOMEBREW_TAP_TOKEN"
path=Formula/ragon.rb
current="$(gh api "repos/$tap/git/trees/main?recursive=1" | jq -r --arg path "$path" '
    if .truncated then error("incomplete tap tree")
    else .tree[] | select(.path == $path) | .sha end
')"
if [[ "$current" == "$(git hash-object "$formula")" ]]; then
    echo "Homebrew formula already points to $tag."
    exit 0
fi
jq -n --arg message "Update Ragon to $tag" --rawfile formula "$formula" --arg sha "$current" '
    {message: $message, branch: "main", content: ($formula | @base64)}
    + (if $sha == "" then {} else {sha: $sha} end)
' | gh api --method PUT "repos/$tap/contents/$path" --input - --jq .content.path
