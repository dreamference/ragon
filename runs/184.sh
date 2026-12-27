#!/usr/bin/env bash
# est_minutes=12
# The node monitor's recorded queue depth, first token, output speed and memory series against what
# the engine metrics route served and what /proc/meminfo said, one sample a minute; then the viewer's
# charts drawn from the recorded document and saved as a picture.
# Default engine: a stand-in that serves changing figures. RAGON_184_ENGINE=127.0.0.1:PORT records a
# real engine instead (a resident model, loaded by the script); RAGON_184_OUT keeps the evidence.
set -u
cd "$(dirname "$0")/.." || exit 1
head=$(git rev-parse HEAD 2>/dev/null) || head=${RAGON_184_HEAD:-unknown}
needs=none
[[ -n ${RAGON_184_ENGINE:-} ]] && needs=model
result=FAIL
out=${RAGON_184_OUT:-$(mktemp -d)}
mkdir -p "$out"
if [[ $(uname -s) == Linux ]]; then
    bin=${MONITOR_BIN:-}
    if [[ -z $bin ]]; then
        target=${CARGO_TARGET_DIR:-$out/target}
        # The crates are built from a copy of their folders: in place, cargo reads the launcher's
        # manifest above them, which belongs to another workspace.
        mkdir -p "$out/src" &&
            (cd ragon-rs && cp -R node-monitor log monitor safegit node-locator vectors "$out/src/") &&
            CARGO_TARGET_DIR=$target cargo build --release -j "${CARGO_BUILD_JOBS:-4}" \
                --manifest-path "$out/src/node-monitor/Cargo.toml" --bin ragon-node-monitor &&
            bin=$target/release/ragon-node-monitor
    fi
    if [[ -n $bin ]] && python3 runs/184.d/check.py "$bin" "$out" && node runs/184.d/view.mjs "$out"; then
        result=PASS
    fi
fi
echo "evidence: $out"
printf 'RUN-RESULT issue=184 result=%s platform=%s head=%s needs=%s\n' "$result" "$(uname -s)-$(uname -m)" "$head" "$needs"
[[ $result == PASS ]]
