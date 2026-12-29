#!/usr/bin/env bash
# Read back the candidate's exact bytes. Caller supplies a fresh directory.
set -euo pipefail
: "${GH_REPO:?}" "${CANDIDATE_SHA:?}" "${PROVEN_SUMS:?}"
[[ $CANDIDATE_SHA =~ ^[0-9a-f]{40}$ && $PROVEN_SUMS =~ ^[0-9a-f]{64}$ ]]
phase=${1:?expected draft, sealed or published}
directory=${2:?expected download directory}
if [[ $phase == resume ]]; then
  candidate="candidate-0.9.12-${CANDIDATE_SHA:0:12}"
  releases=$(gh api --paginate --slurp "repos/$GH_REPO/releases?per_page=100")
  state=$(jq -er --arg tag "$candidate" --arg sha "$CANDIDATE_SHA" '
    [ .[][] | select(.tag_name == $tag or .tag_name == "v0.9.12") ] |
    select(length == 1) | .[0] | select(.target_commitish == $sha) |
    if .draft and .tag_name == $tag then
      if any(.assets[]; .name == "SHA256SUMS.sig") then "sealed" else "draft" end
    elif (.draft | not) and .tag_name == "v0.9.12" then "published" else empty end' <<<"$releases")
  phase=$state
  if [[ $phase == published ]]; then
    [[ $(gh api "repos/$GH_REPO/commits/v0.9.12" --jq .sha) == "$CANDIDATE_SHA" ]]
  else
    refs=$(gh api --paginate "repos/$GH_REPO/git/matching-refs/tags/v0.9.12" --jq '.[].ref')
    if grep -Fxq refs/tags/v0.9.12 <<<"$refs"; then exit 1; fi
  fi
fi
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
  if [[ ${1} != resume ]]; then
    cmp "$directory/SHA256SUMS.sig" "${3:?expected known detached signature}"
  fi
fi
python3 "$(dirname "$0")/promotion_checksums.py" verify "$directory/assets" "$directory/SHA256SUMS"
if [[ ${1} == resume ]]; then echo "phase=$phase" >> "${GITHUB_OUTPUT:?}"; fi
