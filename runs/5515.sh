#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux,spark scope=platform-specific kit=none tools=python3.11,bwrap,ip,nft,sysctl
# covers: One command builds a company network: routed subnets, a firewall that logs its drops, no multicast, and an inspecting proxy as the only way out, under strict certificate checks; it fails when its log or proxy is lost, also beside the end of the command, or is never ready.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5515 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
[[ $(uname -s) == Linux ]] || exit 1
prepare_run_python
cd "$RUN_REPO"
made=0
"$RUN_PYTHON" scripts/company_site.py run -- true || made=$?
[[ $made != 75 ]] || block_run 'no network namespace can be made on this machine'
[[ $made == 0 ]]
RAGON_REQUIRE_NETNS=1 run_pytest 18 tests/test_company_site.py
finish_run
