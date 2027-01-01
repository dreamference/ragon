#!/usr/bin/env bash
# est_minutes=15 needs=model platform=spark,mac,linux kit=none tools=python3.11
# covers: CA13 on this box, a DGX Spark, a Mac, or Linux with an AMD or RTX card: every Claude field against the gate of
# this commit with the box's own model, the switch off and on. A model without image input must refuse images, and its
# image fields stay unproven; where the platform's recipe has image input that is a failure.
# Not covered: Windows (runs/920.ps1), and each platform this run is not on; each needs its own run with a model there.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 920 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=model' || exit 1
# The engine behind the box's own gate, or alone at the public port. It is asked and never changed.
engine=
for port in ${RAGON_RUN_ENGINE_PORT:-18000 8000}; do
    if curl -q -fs -m 10 "http://127.0.0.1:$port/v1/models" | grep -q '"owned_by": *"ragon-engine"' &&
        curl -q -fs -m 10 -H 'Content-Type: application/json' -d '{"messages": [{"role": "user", "content": "one two"}]}' \
            "http://127.0.0.1:$port/tokenize" > /dev/null; then
        engine=$port
        break
    fi
done
if [[ -z $engine ]]; then
    printf '%s\n' 'No verdict: no ragon-serve with /tokenize (#914) answers on this box'
    trap - EXIT
    rm -rf -- "$fixture"
    exit 75
fi

# The platform by its name in the public table: on Linux the card that this engine runs on, not one that is merely there.
case "$RUN_PLATFORM $(uname -s) $(uname -m)" in
    'spark Linux aarch64') proven=dgx-spark ;;
    'mac Darwin arm64') proven=macos ;;
    'linux Linux x86_64')
        select_run_python || exit 1
        proven=$("$RUN_PYTHON" "$RUN_REPO/runs/920.py" card "$engine") ||
            block_run "cannot tell which card the engine at port $engine runs on"
        ;;
    *) exit 1 ;;
esac

copy_source dreamference tests/fixtures tests/claude_api scripts runs/920.py pyproject.toml || exit 1
prepare_run_python > /dev/null || exit 1
cd "$fixture/source" || exit 1
# The gate, the accounts service, the account, its key and the certificate are the product's own, in a
# state folder of this run and on free loopback ports. No file of the user's node is read.
export HOME="$fixture/home" PYTHONPATH="$PWD"
mkdir -p "$HOME" || exit 1
python3 runs/920.py run "$fixture/state" "$engine" "$RUN_EVIDENCE" "$proven" || exit 1
finish_run
