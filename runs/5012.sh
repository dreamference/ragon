#!/usr/bin/env bash
# needs=two-nodes,screen platform=mac est_minutes=15 kit=none tools=python3.11,node,git
set -eu
exec "${RUN_PYTHON:-python3}" "$(dirname "${BASH_SOURCE[0]}")/5012.py" mac
