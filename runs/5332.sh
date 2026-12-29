#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared kit=none tools=cargo,python3.11
# covers: on a node with accounts, a bound user's WeChat message becomes a turn and the answer goes back to WeChat; a stranger gets nothing.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5332 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
# The accounts service that the test starts.
prepare_run_python || exit 1
copy_source .
python3 -m pip install --no-input --no-cache-dir -e "$fixture/source" 2>&1 | tee -a "$RUN_EVIDENCE/python.log"
cd "$fixture/source"
# The workspace of .github/workflows/messengers-e2e.yml, taken from it.
python3 - <<'PYTHON'
from pathlib import Path

import yaml

steps = yaml.safe_load(Path(".github/workflows/messengers-e2e.yml").read_text())["jobs"]["messengers-e2e"]["steps"]
[step] = [step for step in steps if step.get("name") == "Workspace of the bridge crates"]
Path("workspace.sh").write_text(step["run"])
PYTHON
bash -e workspace.sh
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 RUSTC_WRAPPER=
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" RAGON_E2E_MESSENGERS=1 RAGON_REPO_ROOT="$fixture/source"
name=a_wechat_message_of_a_bound_user_becomes_a_turn_on_the_account_and_the_answer_goes_back_to_wechat
cd ragon-rs
cargo test -p ragon-chat --test real_wechat -- --test-threads 1 --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/tests.log"
# The accounts service writes its log lines between the test's name and its result.
grep -Fq "test $name ... " "$RUN_EVIDENCE/tests.log"
grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out' "$RUN_EVIDENCE/tests.log"
finish_run
