#!/usr/bin/env bash
# Read back the candidate's exact bytes. Caller supplies a fresh directory.
set -euo pipefail
: "${GH_REPO:?}" "${CANDIDATE_SHA:?}" "${PROVEN_SUMS:?}"
[[ $CANDIDATE_SHA =~ ^[0-9a-f]{40}$ && $PROVEN_SUMS =~ ^[0-9a-f]{64}$ ]]
[[ ${RELEASE_VERSION:?} =~ ^[0-9]+(\.[0-9]+){2,3}$ ]]
release=v$RELEASE_VERSION
phase=${1:?expected draft, sealed or published}
directory=${2:?expected download directory}
if [[ $phase == resume ]]; then
  candidate="candidate-$RELEASE_VERSION-${CANDIDATE_SHA:0:12}"
  releases=$(gh api --paginate --slurp "repos/$GH_REPO/releases?per_page=100")
  state=$(jq -er --arg tag "$candidate" --arg sha "$CANDIDATE_SHA" --arg release "$release" '
    [ .[][] | select(.tag_name == $tag or .tag_name == $release) ] |
    select(length == 1) | .[0] | select(.target_commitish == $sha) |
    if .draft and .tag_name == $tag then
      if any(.assets[]; .name == "SHA256SUMS.sig") then "sealed" else "draft" end
    elif (.draft | not) and .tag_name == $release then "published" else empty end' <<<"$releases")
  phase=$state
  if [[ $phase == published ]]; then
    [[ $(gh api "repos/$GH_REPO/commits/$release" --jq .sha) == "$CANDIDATE_SHA" ]]
  else
    refs=$(gh api --paginate "repos/$GH_REPO/git/matching-refs/tags/$release" --jq '.[].ref')
    if grep -Fxq "refs/tags/$release" <<<"$refs"; then exit 1; fi
  fi
fi
case $phase in
  draft|sealed) tag="candidate-$RELEASE_VERSION-${CANDIDATE_SHA:0:12}"; draft=true ;;
  published) tag=$release; draft=false ;;
  *) exit 2 ;;
esac
mkdir "$directory" "$directory/assets"
fields=isDraft,tagName,targetCommitish
if [[ $RELEASE_VERSION != 0.9.12 ]]; then fields+=,isPrerelease; fi
metadata=$(gh release view "$tag" -R "$GH_REPO" --json "$fields")
if [[ $RELEASE_VERSION != 0.9.12 ]]; then
  jq -e '.isPrerelease == false' <<<"$metadata" >/dev/null
fi
jq -e --arg sha "$CANDIDATE_SHA" --arg tag "$tag" --argjson draft "$draft" \
  '.targetCommitish == $sha and .tagName == $tag and .isDraft == $draft' <<<"$metadata" >/dev/null
gh release download "$tag" -R "$GH_REPO" -D "$directory/assets"
mv "$directory/assets/SHA256SUMS" "$directory/"
(cd "$directory" && printf '%s  SHA256SUMS\n' "$PROVEN_SUMS" | sha256sum --strict -c -)
if [[ $RELEASE_VERSION != 0.9.12 ]]; then
  # Only an unpublished draft can be repaired. Keep the downloaded bytes for comparison.
  : > "$directory/missing"
  for name in SHA256SUMS.sig SHA256SUMS.digest SHA256SUMS.digest.sig; do
    if [[ -f "$directory/assets/$name" ]]; then
      [[ $1 != draft ]]
      mv "$directory/assets/$name" "$directory/$name"
      if [[ $1 == sealed || $1 == published ]]; then
        cmp "$directory/$name" "$(dirname "${3:?expected known signature}")/$name"
      fi
    else
      [[ $phase != published && $1 != sealed ]]
      echo "$name" >> "$directory/missing"
    fi
  done
  if [[ $1 == resume && $phase != published && -s $directory/missing ]]; then phase=draft; fi
elif [[ $phase != draft ]]; then
  mv "$directory/assets/SHA256SUMS.sig" "$directory/"
  if [[ ${1} != resume ]]; then
    cmp "$directory/SHA256SUMS.sig" "${3:?expected known detached signature}"
  fi
fi
python3 "$(dirname "$0")/promotion_checksums.py" verify "$directory/assets" "$directory/SHA256SUMS"
if [[ ${1} == resume ]]; then echo "phase=$phase" >> "${GITHUB_OUTPUT:?}"; fi
