#!/usr/bin/env bash
# Assemble the release once, before installation and platform proofs.
set -euo pipefail
shopt -s nullglob
[[ ${RELEASE_VERSION:?} =~ ^[0-9]+(\.[0-9]+){2,3}$ ]]
mkdir payload
while IFS= read -r -d '' file; do
  name=${file##*/}
  if [[ -e payload/$name ]]; then
    cmp -- "$file" "payload/$name"
  else
    mv -- "$file" "payload/$name"
  fi
done < <(find builds -type f -print0)
if [[ -f ragon-rs/release-key-transition.pub ]]; then
  cp ragon-rs/release-key-transition.pub{,.sig} payload/
fi
(
  cd payload
  for fragment in ragon-desk-*.sha256; do
    target=${fragment#ragon-desk-}
    sums="ragon-${target%.sha256}.sha256sums"
    test -s "$sums"
    cat "$fragment" >> "$sums"
    rm -- "$fragment"
  done
  sha256sum ragon-glm53-pair-aarch64-unknown-linux-gnu.gz >> ragon-aarch64-unknown-linux-gnu.sha256sums
  for sums in *.sha256sums; do sha256sum --strict --quiet -c "$sums"; done
)
# The newest stable release below this version. Latest may be a newer one.
releases=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq '.[] | select((.draft or .prerelease) | not) | .tag_name | select(test("^v[0-9]+([.][0-9]+){2,3}$"))')
previous=$(printf '%s\n' "$releases" "v$RELEASE_VERSION" | sort -V | awk -v own="v$RELEASE_VERSION" '$0 == own { seen = 1 } !seen { last = $0 } END { print last }')
[[ -n $previous ]]
# Signing metadata is generated during publication, outside the staged payload.
gh release view "$previous" -R "$GITHUB_REPOSITORY" --json assets \
  --jq '.assets[].name | select(IN("SHA256SUMS", "SHA256SUMS.sig", "SHA256SUMS.digest", "SHA256SUMS.digest.sig") | not)' > previous-assets
# 0.9.12 has no desktop app for Windows on Arm; its other Windows on Arm files are still needed.
if [[ $RELEASE_VERSION == 0.9.12 ]]; then
  awk -v excluded="Ragon-Setup-${previous#v}-arm64.exe" '$0 != excluded' previous-assets > without-arm
  mv without-arm previous-assets
fi
flags=(--require ragon-rescue-aarch64-unknown-linux-gnu.gz --require ragon-rescue-x86_64-unknown-linux-gnu.gz)
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc; do
  flags+=(--require "ragon-rescue-$target.gz" --require "ragon-telemetry-export-$target.gz")
done
if [[ $RELEASE_VERSION != 0.9.12 ]]; then
  flags+=(--require "Ragon-Setup-$RELEASE_VERSION-arm64.exe"
    --require "ragon-desktop-$RELEASE_VERSION-windows-arm64.files")
fi
python3 scripts/release_asset_check.py --previous-assets previous-assets --previous-version "${previous#v}" --version "$RELEASE_VERSION" --files payload "${flags[@]}" \
  --require "ragon-sidecars-$RELEASE_VERSION-windows-x86_64.zip" --require plugins-mirror.tar.zst \
  --require "ragon-desktop-$RELEASE_VERSION-windows-x64.files"
jq -e '.model.engines.ragon | {engine_commit, images}' ragon-rs/vectors/model-registry.json > payload/engine-images.json
python3 scripts/promotion_checksums.py write payload SHA256SUMS
tag="candidate-$RELEASE_VERSION-${GITHUB_SHA:0:12}"
existing=$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases?per_page=100" --jq '.[].tag_name')
if grep -Fxq "$tag" <<<"$existing"; then
  echo "A release already exists for $tag" >&2
  echo "For an incomplete, unproven candidate, confirm that no proof or promotion is in progress, then delete only the draft release and rerun staging. See docs/dev/release-on-green.md." >&2
  exit 1
fi
python3 scripts/release_notes.py --version "$RELEASE_VERSION" --candidate > notes.md
if [[ "${CANDIDATE_TRIAL:-false}" == "true" ]]; then
  python3 scripts/promotion_checksums.py verify payload SHA256SUMS
  {
    printf 'Candidate head %s, SHA256SUMS %s\n\n' "$GITHUB_SHA" "$(sha256sum SHA256SUMS | cut -d' ' -f1)"
    cat notes.md
  } >> "$GITHUB_STEP_SUMMARY"
  exit 0
fi
gh release create "$tag" -R "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA" --title "Ragon $RELEASE_VERSION+g${GITHUB_SHA:0:12}" --notes-file notes.md payload/* SHA256SUMS
