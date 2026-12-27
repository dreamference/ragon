#!/usr/bin/env bash
# est_minutes=12 needs=none
set -euo pipefail
export RUN_REPO="${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}"
export RUN_ISSUE="${RUN_ISSUE:-4788}" RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-$(mktemp -d)}"
# A persistent compiler cache can outlive the isolated run fixture.
cargo_tmp=${TMPDIR:-/tmp}
source "$RUN_REPO/runs/common.bash"
start_run 4788 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"
[[ $(git rev-parse HEAD) == "$RUN_HEAD" ]]
copy_source ragon-rs desktop contracts specs scripts dreamference
rm "$fixture/source/ragon-rs/Cargo.toml"
cd "$fixture/source"
for name in the_public_resume_page_keeps_its_single_script_hash_policy the_public_guard_retains_the_document_sandbox the_public_app_keeps_its_blob_media_and_worker_policy the_handler_cannot_replace_the_security_headers; do
    TMPDIR="$cargo_tmp" CARGO_INCREMENTAL=0 cargo test --manifest-path ragon-rs/web/Cargo.toml -j 4 --test public "$name" -- --exact | tee "$RUN_EVIDENCE/$name.log"
    expect_cargo_pass "$RUN_EVIDENCE/$name.log" "$name"
done
finish_run
