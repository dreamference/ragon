#!/usr/bin/env bash
# est_minutes=1 needs=none tools=bash,tar,cargo
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
start_run 7307 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'

mkdir -p "$fixture/checkout/src"
cat > "$fixture/checkout/Cargo.toml" <<'TOML'
[package]
name = "copy-source-proof"
version = "0.1.0"
edition = "2021"
TOML
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$fixture/target}/copy-source-proof"
source_file="$fixture/checkout/src/main.rs"

stage_program() {
    printf 'fn main() { println!("%s"); }\n' "$1" > "$source_file"
    touch -t 200001010000 "$source_file"
    RUN_REPO="$fixture/checkout" copy_source Cargo.toml src
}

cd "$fixture"
stage_program before
cd "$fixture/source"
[[ $(cargo run --offline --quiet --jobs 1) == before ]]
stage_program after
actual=$(cargo run --offline --quiet --jobs 1)
if [[ $actual != after ]]; then
    printf 'Reused target ran %s, expected after\n' "$actual" >&2
    exit 1
fi

finish_run
