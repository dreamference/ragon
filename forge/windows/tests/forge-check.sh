#!/usr/bin/env bash
# Run from a checkout with the project's Python environment and Docker available.
# "export NEW_DIR" creates a private Linux proof bundle. "restore DIR" verifies
# a trusted proof bundle in a fresh Linux forge. Keep the bundle on owned boxes.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
if [[ ${1:-} != repository ]]; then
    if [[ $# != 2 || ( $1 != export && $1 != restore ) ]]; then
        echo "usage: forge-check.sh {export|restore} BUNDLE" >&2
        exit 2
    fi
    exec "${PYTHON:-python3}" "$here/linux_fixture.py" "$1" "$2"
fi

# The fixture invokes this phase with a loopback URL and a temporary work directory.
shift
mode=$1
proof=$2/proof.json
url=${FORGE_PROOF_URL:?}
token=${FORGE_PROOF_TOKEN:?}
api() {
    printf 'Authorization: token %s\n' "$token" |
        curl -q --silent --show-error --fail --max-time 30 --noproxy '*' \
            -H @- -H 'Content-Type: application/json' "$@"
}
login=$(api "$url/api/v1/user" | jq -er .login)
[[ $login == forge-admin ]]
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="http.$url/.extraHeader"
GIT_CONFIG_VALUE_0="Authorization: Basic $(printf '%s:%s' "$login" "$token" | base64 -w0)"
export GIT_CONFIG_VALUE_0 GIT_TERMINAL_PROMPT=0 GIT_CONFIG_NOSYSTEM=1
if [[ $mode == export ]]; then
    repo=proof-$(cat /proc/sys/kernel/random/uuid)
    api -d "{\"name\":\"$repo\",\"private\":true,\"auto_init\":true,\"default_branch\":\"main\"}" "$url/api/v1/user/repos" |
        jq -e --arg repo "$repo" '.private and .name == $repo' >/dev/null
else
    repo=$(jq -er .repo "$proof")
    [[ $repo =~ ^proof-[a-zA-Z0-9-]+$ ]]
fi
remote="$url/$login/$repo.git"
if [[ $mode == export ]]; then
    git clone -qb main "$remote" writer
    git -C writer config user.name dgxcoder
    git -C writer config user.email dgxcoder@dreamference.ai
    git -C writer config commit.gpgsign false
    printf 'baseline\n' >writer/probe
    git -C writer add probe
    git -C writer commit -qm 'Add baseline'
    git -C writer push -q "$remote" main
    git clone -qb main "$remote" reader
    git -C writer switch -qc proof-change
    printf 'change\n' >>writer/probe
    git -C writer commit -qam 'Add change'
    git -C writer push -q "$remote" proof-change
    git -C reader pull -q --ff-only origin proof-change
    base=$(git -C writer rev-parse main)
    head=$(git -C writer rev-parse proof-change)
    [[ $(git -C reader rev-parse HEAD) == "$head" ]]
    pr=$(api -d '{"base":"main","head":"proof-change","title":"Forge backup proof"}' \
        "$url/api/v1/repos/$login/$repo/pulls" | jq -er .number)
    jq -n --arg repo "$repo" --arg base "$base" --arg head "$head" --argjson pr "$pr" \
        '{repo:$repo,base:$base,head:$head,pr:$pr}' >"$proof"
else
    git clone -qb main "$remote" reader
    [[ $(git -C reader rev-parse HEAD) == "$(jq -er .base "$proof")" ]]
    git -C reader pull -q --ff-only origin proof-change
    [[ $(git -C reader rev-parse HEAD) == "$(jq -er .head "$proof")" ]]
fi
pr=$(jq -er '.pr | numbers' "$proof")
api "$url/api/v1/repos/$login/$repo/pulls/$pr" |
    jq -e --slurpfile p "$proof" '.number == $p[0].pr and .state == "open" and
      .base.ref == "main" and .base.sha == $p[0].base and
      .head.ref == "proof-change" and .head.sha == $p[0].head' >/dev/null
