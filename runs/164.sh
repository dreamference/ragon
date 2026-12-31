#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=platform-specific kit=none tools=cargo
# The watchdog tests stand in for reboot and service manager calls.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
head=${RUN_HEAD:-$(git -C "$root" rev-parse HEAD 2>/dev/null || echo unknown)}
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=

finish() {
    local status=$? result=FAIL
    if [[ -n "$work" ]]; then
        rm -rf -- "$work" || status=1
    fi
    if [[ "$status" == 0 ]]; then
        result=PASS
    fi
    printf 'RUN-RESULT issue=164 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] || exit 1
}
trap finish EXIT

# Keep the leaf crate outside the launcher's manifest, which requires the Codex workspace.
work=$(mktemp -d)
for crate in watchdog airgapped node-monitor update-rollback log monitor node-locator safegit telemetry-store vectors; do
    cp -R "$root/ragon-rs/$crate" "$work/"
done
cargo test --manifest-path "$work/watchdog/Cargo.toml" --target-dir "${CARGO_TARGET_DIR:-$work/target}" -j "${CARGO_BUILD_JOBS:-4}"
