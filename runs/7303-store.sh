#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,mac scope=shared kit=none tools=git,cargo
# Prove the stored sign-in update with temporary homes and an in-process proof stand-in.
set -euo pipefail

export RUN_REPO=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd -P)}
export RUN_ISSUE=7303
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD)}
export RUN_PLATFORM=${RUN_PLATFORM:-$(uname -s | tr '[:upper:]' '[:lower:]')}
export RUN_EVIDENCE=${RUN_EVIDENCE:-$(mktemp -d)}
source "$RUN_REPO/runs/common.bash"
start_run 7303 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

copy_source ragon-rs specs tests/fixtures
# The launcher manifest belongs to the Codex export. The store builds standalone.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}"
cargo test --manifest-path "$fixture/source/ragon-rs/primary-store/Cargo.toml" --jobs "${CARGO_BUILD_JOBS:-4}"
finish_run
