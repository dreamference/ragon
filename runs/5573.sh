#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none tools=python3.11,pytest
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 5573 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source README.md LICENSE images scripts/readme_badges.py scripts/share_card.py \
    specs docs/get-started/installation.md docs/assets/desktop/review.png \
    website/assets/brands/jetbrains tests/test_readme_top.py
cd "$fixture/source"
run_pytest 5 --noconftest tests/test_readme_top.py
finish_run
