#!/usr/bin/env bash
# Assemble the release once, before installation and platform proofs.
set -euo pipefail
shopt -s nullglob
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
previous=$(gh release view -R "$GITHUB_REPOSITORY" --json tagName --jq .tagName)
gh release view "$previous" -R "$GITHUB_REPOSITORY" --json assets --jq '.assets[].name | select(. != "SHA256SUMS" and . != "SHA256SUMS.sig")' > previous-assets
flags=()
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc; do
  flags+=(--require "ragon-rescue-$target.gz" --require "ragon-telemetry-export-$target.gz")
done
python3 scripts/release_asset_check.py --previous-assets previous-assets --previous-version "${previous#v}" --version 0.9.12 --files payload "${flags[@]}" \
  --require ragon-sidecars-0.9.12-windows-x86_64.zip --require plugins-mirror.tar.zst \
  --require ragon-desktop-0.9.12-windows-arm64.files --require ragon-desktop-0.9.12-windows-x64.files
jq -e '.model.engines.ragon | {engine_commit, images}' ragon-rs/vectors/model-registry.json > payload/engine-images.json
python3 scripts/promotion_checksums.py write payload SHA256SUMS
tag="candidate-0.9.12-${GITHUB_SHA:0:12}"
python3 scripts/release_notes.py --version 0.9.12 > notes.md
gh release create "$tag" -R "$GITHUB_REPOSITORY" --draft --target "$GITHUB_SHA" --title "Ragon 0.9.12+g${GITHUB_SHA:0:12}" --notes-file notes.md payload/* SHA256SUMS
