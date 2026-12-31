#!/usr/bin/env bash
# est_minutes=15
# platform=linux,mac
# needs=none
# kit=none
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
issue=${1:-4901}
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
[[ $platform != darwin ]] || platform=mac
receipt=${2:-'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'}
head=$(git -C "$root" rev-parse HEAD)
fixture=$(mktemp -d)
log=$fixture/result
result=FAIL
finish() {
    rm -rf -- "$fixture"
    printf "$receipt\n" "$issue" "$result" "$platform" "$head"
}
trap finish EXIT
case "$platform" in linux|mac) ;; *) exit 1 ;; esac

# The launcher manifest inherits from the patched Codex workspace. Run its
# standalone crates from a disposable copy with their relative paths intact.
git -C "$root" archive "$head" | tar -xm -C "$fixture"
mv "$fixture/ragon-rs/Cargo.toml" "$fixture/ragon-rs/Cargo.toml.launcher"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"

check() {
    local crate=$1 name=$2
    shift 2
    cargo test --manifest-path "$fixture/ragon-rs/$crate/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}" \
        "$@" -- --exact "$name" >"$log" 2>&1 || { tail -30 "$log"; return 1; }
    grep -Fx "test $name ... ok" "$log" || { tail -15 "$log"; return 1; }
}

case "$issue" in
    4901)
        for test in remote_archive_retries_after_agent_restart local_archive_and_deletion_reach_the_manifest \
            local_unarchive_supersedes_a_failed_remote_archive renaming_a_thread_preserves_a_pending_archive; do
            check sync "$test" --test cli_commands
        done
        check sync agent::tests::forgotten_threads_have_no_pending_commands --lib
        check sync agent::tests::a_long_failure_remains_visible_and_recovers --lib
        ;;
    4909) check sync enable_moves_existing_pairing_to_new_port_only_after_authentication --test cli_commands ;;
    4912)
        check sync executed_send_ack_survives_disconnect_and_host_restart --test live
        check web sync_live::tests::a_receipt_from_before_restart_cannot_complete_a_new_send --lib
        ;;
    *) exit 1 ;;
esac
result=PASS
