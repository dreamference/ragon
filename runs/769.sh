#!/bin/bash
# Run script for tracker #769: a pair of two DGX Spark drafts when the settings file does not name the switch.
# est_minutes=3 needs=none platform=linux scope=shared kit=none
# Real setup, stage and front commands against stand-in stages: no model, no GPU, no network. It does not show speed.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 769 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# 1.0 of tokenizers has no `decode`; the product takes the version before it.
prepare_run_python "tokenizers<0.24" || exit 1
# The runner's checkout is read only.
copy_source . || exit 1
cd "$fixture/source"
weights=tests/test_advisor_8bit_weights.py
run_pytest 7 "$weights::test_a_settings_file_that_names_neither_switch_has_8bit_weights_and_drafts" \
    "$weights::test_each_default_decides_its_own_switch_and_only_where_the_file_is_silent" \
    "$weights::test_a_mac_never_has_8bit_weights_also_before_its_first_setup"
finish_run
