#!/usr/bin/env bash
# est_minutes=15 needs=none
# macOS test failures (#4970), the items #3754 and #3755, on Linux or a Mac: the kakao tests at macOS's default limit of 256 open files, and the
# Signal trace test with a temporary folder as long as macOS's. The other items of the package are not part of it. Needs cargo.
cd "$(dirname "$0")/.." || exit 1
result=PASS
# The crates are built from a copy without the launcher's manifest: cargo would take it for their workspace.
copy=$(mktemp -d) || exit 1
# 52 bytes: macOS's own is 48 and its socket paths are 4 bytes shorter than Linux's.
long=$(mktemp -d /tmp/ragon-4970-XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX) || exit 1
trap 'rm -rf "$copy" "$long"' EXIT
cp -r ragon-rs contracts "$copy/" && rm "$copy/ragon-rs/Cargo.toml" || exit 1
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$copy/target}
cargo test --manifest-path "$copy/ragon-rs/chat/Cargo.toml" --test kakao --no-run || result=FAIL
cargo test --manifest-path "$copy/ragon-rs/signal/Cargo.toml" --lib --no-run || result=FAIL
(ulimit -n 256 && cargo test --manifest-path "$copy/ragon-rs/chat/Cargo.toml" --test kakao) || result=FAIL
TMPDIR=$long/ cargo test --manifest-path "$copy/ragon-rs/signal/Cargo.toml" --lib -- an_accepted_message_is || result=FAIL
echo "RUN-RESULT issue=4970 result=$result platform=$(uname -s | tr A-Z a-z) head=$(git rev-parse HEAD 2>/dev/null || echo unknown) needs=none"
[[ $result == PASS ]]
