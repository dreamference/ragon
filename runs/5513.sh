#!/usr/bin/env bash
# Run script of #5513: node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver
# est_minutes=20 needs=none platform=linux scope=shared kit=none tools=python3,cargo
# A throwaway home and a fresh export of the pinned Codex with the launcher; no model, loopback only.
#   bash runs/5513.sh      PYTHON, CARGO_TARGET_DIR and RAGON_RUN_JOBS may name their own
set -u
umask 022
cd "$(dirname "$0")/.." || exit 1
platform="$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)"
head=$(git rev-parse HEAD)
result=FAIL
if work=$(mktemp -d); then
    trap 'rm -rf -- "$work"' EXIT
    export CARGO_HOME=${CARGO_HOME:-$HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$HOME/.rustup}
    mkdir -p "$work/home"
    if PYTHONPATH=$PWD "${PYTHON:-python3}" - "$work/source" "$work/v8" <<'PYTHON'
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

source, env = sys.argv[1:]
if not CodexBrandedBuilder.prepare_source(source):
    sys.exit(1)
v8 = CodexBrandedBuilder.fetch_rusty_v8(source)
if not v8:
    sys.exit("V8 verification failed")
Path(env).write_text("".join(f"{name}={value}\n" for name, value in v8.items()))
PYTHON
    then
        mapfile -t v8 < "$work/v8"
        target=${CARGO_TARGET_DIR:-$work/target}
        log="$(cd "$work/source/codex-rs" && env "${v8[@]}" HOME="$work/home" \
            cargo test -p ragon-launcher --lib -j "${RAGON_RUN_JOBS:-4}" --target-dir "$target" \
            node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver -- --exact 2>&1)" && status=0 || status=1
        printf '%s\n' "$log" | tail -n 40
        # By name, so a test that is gone, renamed or still ignored cannot pass unnoticed.
        case "$status $log" in "0 "*"test node_model_transfer::tests::powershell_refusal_falls_back_to_the_legacy_model_receiver ... ok"*) result=PASS ;; esac
    fi
fi
printf 'RUN-RESULT issue=5513 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[ "$result" = PASS ]
