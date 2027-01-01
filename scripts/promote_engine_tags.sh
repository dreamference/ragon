#!/usr/bin/env bash
set -euo pipefail
mode=${1:?expected verify or publish}
[[ $mode == verify || $mode == publish ]]
[[ ${RELEASE_VERSION:?} =~ ^[0-9]+(\.[0-9]+){2,3}$ ]]
[[ ${GH_REPO:?} == dreamference/ragon ]]
pin=ragon-rs/vectors/model-registry.json
jq -e '.model.engines.ragon | {engine_commit, images}' "$pin" > "$RUNNER_TEMP/engine-images.json"
if [[ $mode == verify ]]; then
  cmp "$RUNNER_TEMP/engine-images.json" candidate/assets/engine-images.json
else
  cmp "$RUNNER_TEMP/engine-images.json" published/assets/engine-images.json
fi
engine=$(jq -er '.model.engines.ragon.engine_commit' "$pin")
[[ $engine =~ ^[0-9a-f]{40}$ ]]
auth=$(mktemp -d)
trap 'rm -rf -- "$auth"' EXIT
printf '%s' "${GH_TOKEN:?}" | skopeo login --authfile "$auth/auth.json" --username "$GITHUB_ACTOR" --password-stdin ghcr.io >/dev/null
for platform in gb10 strix-halo-linux; do
  ref=$(jq -er --arg platform "$platform" '.model.engines.ragon.images[$platform]' "$pin")
  repository=ghcr.io/dreamference/ragon-serve
  if [[ $platform == strix-halo-linux ]]; then repository+=-hip; fi
  digest=${ref#*@}
  [[ $digest =~ ^sha256:[0-9a-f]{64}$ && $ref == "$repository@$digest" ]]
  raw_digest() {
    skopeo inspect --authfile "$auth/auth.json" --raw "docker://$1" | skopeo manifest-digest /dev/stdin
  }
  [[ $(raw_digest "$repository:${engine:0:12}") == "$digest" ]]
  if [[ $mode == verify ]]; then
    # PUT the already proven bytes under the existing hash tag before signing.
    skopeo copy --authfile "$auth/auth.json" --all --preserve-digests "docker://$ref" "docker://$repository:${engine:0:12}"
    [[ $(raw_digest "$repository:${engine:0:12}") == "$digest" ]]
  else
    skopeo copy --authfile "$auth/auth.json" --all --preserve-digests "docker://$ref" "docker://$repository:$RELEASE_VERSION"
    [[ $(raw_digest "$repository:$RELEASE_VERSION") == "$digest" ]]
  fi
done
