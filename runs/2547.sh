#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux kit=none tools=python3.11
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 2547 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
require_linux

copy_source contracts dreamference scripts tests install.sh
prepare_run_python || exit 1
cd "$fixture/source"
suite=tests/test_install_sh_venv_folder.py
run_pytest 11 \
    "$suite::test_a_folder_with_other_files_is_refused_and_keeps_them" \
    "$suite::test_a_python3_without_venv_leaves_the_folder_as_it_was" \
    "$suite::test_a_file_that_comes_while_python3_cannot_make_a_virtualenv_stays" \
    "$suite::test_a_file_that_comes_while_the_virtualenv_itself_fails_stays"
finish_run
