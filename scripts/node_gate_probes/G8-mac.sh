#!/usr/bin/env bash
# Mac node gate G8. See mac_measurements.py for the measurement inputs.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
exec "${NODE_GATE_PYTHON:-python3}" "$here/mac_measurements.py" G8
