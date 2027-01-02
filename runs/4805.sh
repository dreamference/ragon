#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -eu
exec bash "$(dirname "$0")/4801.sh" 4805 \
    tests/test_cli_entry_points.py::test_init_refuses_an_unoffered_model_before_writing
