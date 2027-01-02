#!/usr/bin/env bash
# est_minutes=20
# covers: The web server's certificate work (spec step 7): renewal while it serves and by its own look,
# the shared disk protocol, and the Python and Rust writers on one folder. It builds in a copy of its
# own; CARGO_TARGET_DIR keeps the built crates between runs.
set -u
cd -- "$(dirname -- "$0")/.." || exit 1
python=$(realpath -s -- "${PYTHON:-.venv/bin/python}")
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=$(git rev-parse HEAD)
copy=$(mktemp -d)
trap 'rm -rf -- "$copy"' EXIT
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$copy/target}

check() {
    git archive HEAD | tar -x -C "$copy" || return 1
    # Without the launcher's manifest the web crate builds on its own, outside the Codex workspace.
    rm -- "$copy/ragon-rs/Cargo.toml" || return 1
    cd -- "$copy/ragon-rs/web" || return 1
    cargo test -j "${CARGO_JOBS:-6}" --lib -- node_tls:: tls:: cli:: || return 1
    cargo build -j "${CARGO_JOBS:-6}" --example node_certificate || return 1
    cd -- "$copy" || return 1
    RAGON_RELEASE_GATE=1 RAGON_NODE_CERTIFICATE=$CARGO_TARGET_DIR/debug/examples/node_certificate \
        "$python" -m pytest -q tests/test_certificate_two_at_once.py
}

result=FAIL
status=1
if check; then
    result=PASS
    status=0
fi
printf 'RUN-RESULT issue=7206 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
exit "$status"
