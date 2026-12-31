#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux,spark,mac scope=shared kit=none tools=cargo
# macOS test failures (#4970), the items #3754 and #3755, on Linux or a Mac: the kakao tests at macOS's default limit of 256 open files, and the
# Signal trace test with a temporary folder as long as macOS's. The other items of the package are not part of it.
set -euo pipefail
host_tmpdir=${TMPDIR:-/tmp}
export RUN_REPO="${RUN_REPO:-$(cd -- "$(dirname -- "$0")/.." && pwd)}"
export RUN_HEAD="${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}"
export RUN_ISSUE="${RUN_ISSUE:-4970}"
export RUN_PLATFORM="${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]' | sed 's/^darwin$/mac/')}"
export RUN_EVIDENCE="${RUN_EVIDENCE:-${host_tmpdir%/}/ragon-proof-4970-$RUN_HEAD}"
source "$RUN_REPO/runs/common.bash"
start_run 4970 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

long=
cleanup_run() {
    [[ -z $long ]] || rm -rf -- "$long"
}
if [[ $(uname -s) == Darwin && ${#host_tmpdir} -ge 48 ]]; then
    signal_tmpdir=${host_tmpdir%/}/
else
    # 52 bytes: macOS's own is 48 and its socket paths are 4 bytes shorter than Linux's.
    long=$(mktemp -d /tmp/ragon-4970-XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX)
    signal_tmpdir=$long/
fi

# The crates are built from a copy without the launcher's manifest: cargo would take it for their workspace.
copy_source ragon-rs contracts
rm -f "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
jobs=(-j "${CARGO_BUILD_JOBS:-4}")
cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --test kakao --no-run > "$RUN_EVIDENCE/build-kakao.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/build-kakao.log"; exit 1; }
cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/signal/Cargo.toml" --lib --no-run > "$RUN_EVIDENCE/build-signal.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/build-signal.log"; exit 1; }
(ulimit -n 256 && cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/chat/Cargo.toml" --test kakao) > "$RUN_EVIDENCE/kakao.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/kakao.log"; exit 1; }
grep -Eq '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored' "$RUN_EVIDENCE/kakao.log"
trace_test=serve::tests::an_accepted_message_is_one_trace_named_beside_the_turn_and_nothing_with_telemetry_off
TMPDIR="$signal_tmpdir" cargo test "${jobs[@]}" --manifest-path "$fixture/source/ragon-rs/signal/Cargo.toml" --lib "$trace_test" -- --exact > "$RUN_EVIDENCE/signal.log" 2>&1 ||
    { tail -n 30 "$RUN_EVIDENCE/signal.log"; exit 1; }
expect_cargo_pass "$RUN_EVIDENCE/signal.log" "$trace_test"
finish_run
