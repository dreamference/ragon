#!/usr/bin/env bash
# Run while holding the stable-release-publication group.
set -euo pipefail

repository=${1:?repository required}
version=${2:?version required}
latest=$(gh api "repos/$repository/releases/latest" --jq .tag_name)
if [[ ! "$latest" =~ ^v[0-9]+(\.[0-9]+){2,3}$ ]]; then
  echo "Latest does not name a stable version" >&2
  exit 1
fi

newest=$(printf '%s\n' "${latest#v}" "$version" | sort -V | tail -n 1)
if [[ "$newest" == "$version" ]]; then
  echo --latest
else
  echo --latest=false
fi
