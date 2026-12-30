#!/usr/bin/env bash
# needs=model platform=mac est_minutes=35 kit=none tools=python3.11,git
set -eu
exec "${RUN_PYTHON:-python3}" "$(dirname "${BASH_SOURCE[0]}")/4540.py" mac
