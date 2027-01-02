#!/usr/bin/env bash
# Tracker #6759: exercise both CTest class readers against fixture inventories.
# est_minutes=1 needs=none platform=linux,mac scope=shared kit=none tools=git,python3
# Set RUN_ENGINE_REPO to a clean engine checkout at the product's pinned commit, or let the script stage it.
set -euo pipefail

platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
head=${RUN_HEAD:-unknown}
staging=
cleanup() {
    local status=$? result=FAIL
    trap - EXIT
    if [[ -n ${staging:-} ]]; then
        rm -rf -- "$staging" || status=1
    fi
    if (( status == 0 )); then
        result=PASS
    fi
    printf 'RUN-RESULT issue=6759 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    exit "$(( status != 0 ))"
}
trap cleanup EXIT
trap 'exit 1' TERM HUP INT

product=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
product=$(cd "$product" && pwd -P)
export GIT_TERMINAL_PROMPT=0 PYTHONDONTWRITEBYTECODE=1
staging=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6759.XXXXXX")

pin=
if [[ -e $product/.git ]]; then
    repo_head=$(git -C "$product" rev-parse HEAD)
    if [[ -n ${RUN_HEAD:-} ]]; then
        [[ $RUN_HEAD =~ ^[0-9a-f]{40}$ && $repo_head == "$RUN_HEAD" ]]
        head=$RUN_HEAD
    else
        head=$repo_head
    fi
    tree=$(git -C "$product" ls-tree "$head" -- ragon-engine)
    read -r mode kind pin _ <<< "$tree"
    [[ $mode == 160000 && $kind == commit ]]
    if [[ -n ${RUN_ENGINE_HEAD:-} ]]; then
        [[ $RUN_ENGINE_HEAD == "$pin" ]]
    fi
else
    [[ $head =~ ^[0-9a-f]{40}$ ]]
    if [[ -n ${RUN_ENGINE_HEAD:-} ]]; then
        pin=$RUN_ENGINE_HEAD
    elif [[ -z ${RUN_PRODUCT_URL:-} && -f $product/.github/release-engine-macos.json ]]; then
        pin=$(python3 - "$product/.github/release-engine-macos.json" \
            "$product/.github/release-engine-windows.json" <<'PY' || true
import json
import pathlib
import sys

pins = {
    json.loads(pathlib.Path(path).read_text(encoding="utf-8"))["engine_commit"]
    for path in sys.argv[1:]
    if pathlib.Path(path).is_file()
}
if len(pins) != 1:
    sys.exit(1)
print(next(iter(pins)))
PY
        )
    fi
    if [[ -z $pin ]]; then
        product_url=${RUN_PRODUCT_URL:-https://github.com/dreamference/ragon.git}
        git init -q --bare --template= "$staging/product.git"
        git -C "$staging/product.git" fetch -q --depth 1 --filter=tree:0 "$product_url" "$head"
        tree=$(git -C "$staging/product.git" ls-tree FETCH_HEAD -- ragon-engine)
        read -r mode kind pin _ <<< "$tree"
        [[ $mode == 160000 && $kind == commit ]]
    fi
fi
[[ $pin =~ ^[0-9a-f]{40}$ ]]

if [[ -n ${RUN_ENGINE_REPO:-} ]]; then
    engine=$RUN_ENGINE_REPO
elif [[ -e $product/ragon-engine/.git &&
        $(git -C "$product/ragon-engine" rev-parse HEAD 2>/dev/null || true) == "$pin" &&
        -z $(git -C "$product/ragon-engine" status --porcelain --untracked-files=no 2>/dev/null || echo dirty) ]]; then
    engine=$product/ragon-engine
else
    engine="$staging/ragon-engine"
    engine_url=${RUN_ENGINE_URL:-$(git config -f "$product/.gitmodules" submodule.ragon-engine.url)}
    git init -q --template= "$engine"
    git -C "$engine" fetch -q --depth 1 "$engine_url" "$pin"
    git -C "$engine" checkout -q --detach FETCH_HEAD
fi

[[ -e $engine/.git ]] || {
    printf 'Engine directory is not a Git checkout\n' >&2
    exit 1
}
[[ $(git -C "$engine" rev-parse HEAD) == "$pin" ]] || {
    printf 'Engine checkout is not at pinned commit %s\n' "$pin" >&2
    exit 1
}
[[ -z $(git -C "$engine" status --porcelain --untracked-files=no) ]] || {
    printf 'Engine checkout has uncommitted tracked changes\n' >&2
    exit 1
}

status=0
python3 "$engine/tests/test_check_ctest_classes.py" -v || status=1
python3 "$product/tests/test_engine_ctest_proxygen.py" -v || status=1
exit "$status"
