#!/usr/bin/env bash
# Read back the candidate's exact bytes. Caller supplies a fresh directory.
set -euo pipefail
: "${GH_REPO:?}" "${CANDIDATE_SHA:?}" "${PROVEN_SUMS:?}"
[[ $CANDIDATE_SHA =~ ^[0-9a-f]{40}$ && $PROVEN_SUMS =~ ^[0-9a-f]{64}$ ]]
phase=${1:?expected draft, sealed or published}
directory=${2:?expected download directory}
case $phase in
  draft|sealed) tag="candidate-0.9.12-${CANDIDATE_SHA:0:12}"; draft=true ;;
  published) tag=v0.9.12; draft=false ;;
  *) exit 2 ;;
esac
mkdir "$directory" "$directory/assets"
metadata=$(gh release view "$tag" -R "$GH_REPO" --json isDraft,tagName,targetCommitish)
jq -e --arg sha "$CANDIDATE_SHA" --arg tag "$tag" --argjson draft "$draft" \
  '.targetCommitish == $sha and .tagName == $tag and .isDraft == $draft' <<<"$metadata" >/dev/null
gh release download "$tag" -R "$GH_REPO" -D "$directory/assets"
mv "$directory/assets/SHA256SUMS" "$directory/"
(cd "$directory" && printf '%s  SHA256SUMS\n' "$PROVEN_SUMS" | sha256sum --strict -c -)
if [[ $phase != draft ]]; then
  mv "$directory/assets/SHA256SUMS.sig" "$directory/"
  cmp "$directory/SHA256SUMS.sig" "${3:?expected known detached signature}"
fi
python3 "$(dirname "$0")/promotion_checksums.py" verify "$directory/assets" "$directory/SHA256SUMS"
