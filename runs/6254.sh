#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6254 RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    export RUN_EVIDENCE=$(mktemp -d)
    cleanup_run() { rm -rf -- "$RUN_EVIDENCE"; }
fi
source "$RUN_REPO/runs/common.bash"
start_run 6254 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
copy_source ragon-rs/whole-write
# The product crate inherits tempfile from the Codex workspace.
cd "$fixture/source"
version=$(awk '/^name = "tempfile"$/ { getline; gsub(/"/, "", $3); print $3; exit }' "$RUN_REPO/codex-patches/Cargo.lock")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
cat > Cargo.toml <<MANIFEST
[workspace]
members = ["ragon-rs/whole-write"]
resolver = "3"
[workspace.dependencies]
tempfile = "=$version"
MANIFEST
name=tests::a_failed_copy_leaves_a_file_it_did_not_create
cargo test -j "${CARGO_BUILD_JOBS:-6}" -p ragon-whole-write --lib "$name" -- --exact 2>&1 | tee "$RUN_EVIDENCE/tests.log"
expect_cargo_pass "$RUN_EVIDENCE/tests.log" "$name"
finish_run
