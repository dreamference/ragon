#!/usr/bin/env bash
set -eu
exec python3 "$(dirname "$0")/amd_probe.py" G10
