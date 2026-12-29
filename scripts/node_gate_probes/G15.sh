#!/usr/bin/env bash
# Read this platform's finished G15 run under NODE_GATE_RESULTS.
set -eu
exec python3 "$(dirname "$0")/long_run.py" G15 "$(uname -s)"
