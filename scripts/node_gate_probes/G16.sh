#!/usr/bin/env bash
# Read this platform's finished G16 run under NODE_GATE_RESULTS.
set -eu
exec python3 "$(dirname "$0")/long_run.py" G16 "$(uname -s)"
