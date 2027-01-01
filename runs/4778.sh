#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=git,python3.11,cargo
# Requires Cargo, Python 3.11+ and the pinned Codex source. Tests use loopback fixtures.
set -u -o pipefail
result=FAIL
head=unknown
fixture=
platform=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
finish() {
    if [[ -n "$fixture" ]]; then
        rm -rf -- "$fixture"
    fi
    printf 'RUN-RESULT issue=4778 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT

cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD) || exit 1
fixture=$(mktemp -d) || exit 1
git archive "$head" ragon-rs | tar -xm -C "$fixture" || exit 1
cp codex-patches/Cargo.lock "$fixture/ragon-rs/Cargo.lock" || exit 1
manifest=codex/codex-rs/Cargo.toml
if [[ ! -f $manifest ]]; then
    # The checkout of a run has no codex source: the manifest is read from the pinned release tag.
    tag=$(python3 -c 'from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG as t; print(t)') || exit 1
    url=$(git config -f .gitmodules submodule.codex.url) || exit 1
    git init -q "$fixture/codex" || exit 1
    git -C "$fixture/codex" fetch -q --depth 1 "$url" "refs/tags/$tag" || exit 1
    manifest=$fixture/codex.toml
    git -C "$fixture/codex" show FETCH_HEAD:codex-rs/Cargo.toml > "$manifest" || exit 1
fi
python3 - "$manifest" > "$fixture/ragon-rs/Cargo.toml" <<'PY' || exit 1
import json
import sys
import tomllib

with open(sys.argv[1], "rb") as source:
    versions = tomllib.load(source)["workspace"]["dependencies"]
print('[workspace]\nresolver = "2"\nmembers = ["advise"]\nexclude = ["safegit", "airgapped"]\n[workspace.dependencies]')
for name in ("libc", "reqwest", "serde_json", "sha2", "tempfile", "tokio", "toml"):
    entry = versions[name]
    if isinstance(entry, str):
        entry = {"version": entry}
    settings = ", ".join(f"{key} = {json.dumps(value)}" for key, value in entry.items())
    print(f"{name} = {{ {settings} }}")
PY

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cd "$fixture/ragon-rs" || exit 1
check() {
    local file=$1 test=$2 log="$fixture/$2.log"
    if cargo test -j "${CARGO_BUILD_JOBS:-4}" -p ragon-advise --test "$file" "$test" -- --exact > "$log" 2>&1 &&
        grep -Fq '1 passed; 0 failed' "$log"; then
        grep -Fx "test $test ... ok" "$log" || return 1
        grep -F 'test result:' "$log"
        return 0
    fi
    tail -n 25 "$log"
    return 1
}

check hooks shell_created_files_are_reviewed_and_private_inputs_stay_out_of_the_diff || exit 1
check hooks an_offline_advisor_is_searched_for_again_after_the_miss_expires || exit 1
check stream_stages a_failed_whole_answer_is_logged_without_retrying || exit 1
check stream_stages a_failed_streamed_answer_is_logged_without_retrying || exit 1
result=PASS
