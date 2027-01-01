#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux scope=platform-specific:linux kit=none
# Drive the real systemd manager, ledger and alert store over a scripted host whose bridge listing fails.
set -euo pipefail

result=FAIL
work=
head=unknown
platform=${RUN_PLATFORM:-linux}

finish() {
    if [[ -n "$work" ]]; then
        rm -rf -- "$work" || result=FAIL
    fi
    printf 'RUN-RESULT issue=6795 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
    [[ "$result" == PASS ]] && exit 0
    exit 1
}
trap finish EXIT
trap 'exit 1' HUP INT TERM

repo=${RUN_REPO:-$(cd "$(dirname "$0")/.." && pwd)}
head=$(git -C "$repo" rev-parse HEAD)
[[ "${RUN_ISSUE:-6795}" == 6795 && "${RUN_HEAD:-$head}" == "$head" ]]
work=$(mktemp -d "${TMPDIR:-/tmp}/ragon-run-6795.XXXXXX")
git -C "$repo" archive "$head" ragon-rs codex-patches/Cargo.lock | tar -xf - -C "$work"

# The node monitor and the crates beside it build without the launcher in a scratch workspace.
cd "$work/ragon-rs"
for manifest in */Cargo.toml; do
    sed '/^\[workspace\]$/d' "$manifest" > "$manifest.tmp"
    mv "$manifest.tmp" "$manifest"
done
printf '[workspace]\nresolver = "2"\nmembers = ["node-monitor"]\n' > Cargo.toml
cp ../codex-patches/Cargo.lock Cargo.lock

export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
export PATH="$PATH:$CARGO_HOME/bin" CARGO_INCREMENTAL=0
export HOME="$work/home"
mkdir -p "$HOME"

cargo test --release -j "${CARGO_BUILD_JOBS:-4}" -p ragon-node-monitor --lib \
    a_failed_bridge_listing -- --include-ignored | tee "$work/results"
grep -Fq "test result: ok. 1 passed; 0 failed; 0 ignored;" "$work/results"
result=PASS
