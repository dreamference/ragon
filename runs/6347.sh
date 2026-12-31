#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
set -euo pipefail
export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=6347
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 6347 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs specs tests/fixtures
# The launcher's manifest needs the Codex workspace. The web crate stands alone.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
for name in handed_over_browser_can_renew_after_web_restart \
    handed_over_browser_can_renew_after_another_browsers_sign_in \
    the_kept_sign_ins_hold_no_credential_and_are_the_owners_alone \
    a_restart_gives_the_session_to_no_other_browser \
    a_kept_sign_in_goes_with_its_session; do
    log="$RUN_EVIDENCE/$name.log"
    cargo test -j 6 --manifest-path "$fixture/source/ragon-rs/web/Cargo.toml" --test auth_login "$name" -- --exact \
        > "$log" 2>&1 || { tail -n 25 "$log"; exit 1; }
    expect_cargo_pass "$log" "$name"
done
finish_run
