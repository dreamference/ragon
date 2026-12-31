#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux,spark,mac scope=shared kit=none
set -eu
exec bash "$(dirname "$0")/config-ports.bash" 4806 \
    tests/test_config.py::test_save_keeps_environment_values_out_of_the_file
