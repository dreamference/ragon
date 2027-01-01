#!/usr/bin/env bash
# est_minutes=3 needs=none platform=linux,spark,mac scope=shared kit=none tools=python3.12
set -euo pipefail
source "$(dirname "$0")/common.bash"
start_run 5865 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
cd "$RUN_REPO"

python3.12 -m venv "$fixture/venv"
python="$fixture/venv/bin/python"
grep -E '^(av|faster-whisper)==' scripts/mac_sidecars_lock.txt > "$fixture/locked.txt"
if [[ $(uname -s) == Darwin ]]; then
    # The lock hashes name the actual arm64 Mac wheels.
    "$python" -m pip download --only-binary=:all: --require-hashes --no-deps \
        --dest "$fixture/wheels" -r "$fixture/locked.txt"
    "$python" -m pip install --only-binary=:all: "$fixture/wheels/"*.whl pytest
else
    # Linux uses the same versions with platform-specific wheel hashes.
    cut -d ' ' -f 1 "$fixture/locked.txt" > "$fixture/versions.txt"
    "$python" -m pip install --only-binary=:all: -r "$fixture/versions.txt" pytest
fi

export RAGON_TEST_MAC_SIDECAR_DECODER=1
"$python" -m pytest --noconftest --runxfail -q \
    tests/test_mac_sidecars_bundle.py::test_locked_speech_decoder_reads_pcm_wav
finish_run
