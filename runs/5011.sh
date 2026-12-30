#!/usr/bin/env bash
# needs=model,gpu platform=spark,linux,mac est_minutes=90 kit=none tools=python3.11,git
set -eu
exec "${RUN_PYTHON:-python3}" "$(dirname "${BASH_SOURCE[0]}")/5011.py"
