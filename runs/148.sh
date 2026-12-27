#!/usr/bin/env bash
# est_minutes=2
# 0.9.12 partial proof: task mining, stage persistence, and eval's missing-host guard.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="$(uname -s)-$(uname -m)"
scratch=$(mktemp -d)
finish() {
    local rc=$? result=FAIL
    rm -rf -- "$scratch"
    if (( rc == 0 )); then result=PASS; fi
    echo "RUN-RESULT issue=148 result=$result platform=$platform head=$head needs=none"
}
trap finish EXIT
export HOME="$scratch/home" GIT_CONFIG_NOSYSTEM=1
export XDG_CONFIG_HOME="$HOME/.config" XDG_DATA_HOME="$HOME/.local/share"
export DREAMFERENCE_VLLM_HOST=http://localhost:1 NO_PROXY=localhost
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE PYTHONOPTIMIZE
mkdir -p "$HOME"
python=.venv/bin/python
if [[ ! -x "$python" ]]; then python=python3; fi
"$python" -c 'from dreamference.node.node_identity import NodeIdentity; NodeIdentity.ensure()'

repo="$scratch/repo"
git init -q "$repo"
git -C "$repo" config user.name Fixture
git -C "$repo" config user.email fixture@example.invalid
git -C "$repo" commit --allow-empty -qm 'Initialize fixture repository'
for ((i=1; i<=50; i++)); do
    echo "VALUE = $i" > "$repo/value.py"
    printf 'from value import VALUE\n\ndef test_value():\n    assert VALUE == %d\n' "$i" > "$repo/test_value.py"
    git -C "$repo" add value.py test_value.py
    when="$((1700000000 + i)) +0000"
    GIT_AUTHOR_DATE="$when" GIT_COMMITTER_DATE="$when" git -C "$repo" commit -qm "Update expected value to $i"
done
train() {
    "$python" -c 'import sys; from dreamference.cli import main; main(sys.argv[1:])' \
        adapter train fixture --repo "$repo" "$@"
}
echo 'Scope: data, persisted run state, and eval preconditions only.'
train --stage data
run="$XDG_DATA_HOME/dreamference/adapters/train/fixture"
"$python" - "$run" "$repo" <<'PY'
import json
import subprocess
import sys
from pathlib import Path

run = Path(sys.argv[1])
commits = subprocess.check_output(
    ["git", "-C", sys.argv[2], "rev-list", "--reverse", "HEAD"], text=True
).splitlines()[1:]
tasks = json.loads((run / "tasks.json").read_text())
assert len(commits) == 50
assert [task["commit"] for task in tasks["train"]] == commits[:30]
assert [task["commit"] for task in tasks["holdout"]] == commits[30:]
assert json.loads((run / "train-config.json").read_text())["repo"] == sys.argv[2]
print("Verified exact commit IDs for 30 training tasks and 20 holdouts.")
PY

rc=0
train --stage eval > "$scratch/eval.log" 2>&1 || rc=$?
cat "$scratch/eval.log"
[[ "$rc" == 1 ]]
grep -Fq 'eval_hosts' "$scratch/eval.log"
"$python" - "$run/state.json" <<'PY'
import json
import sys
from pathlib import Path

assert json.loads(Path(sys.argv[1]).read_text())["done"] == ["data"]
print("Eval refused missing served endpoints and left only data marked complete.")
PY

# Record the 0.9.12 CLI diagnostic on builds which lack the trainer. Never start a training job.
if "$python" -c 'from importlib.util import find_spec; import sys; sys.exit(find_spec("dreamference.hardware.adapter_train_trainer") is not None)'; then
    rc=0
    train --stage train > "$scratch/train.log" 2>&1 || rc=$?
    cat "$scratch/train.log"
    [[ "$rc" == 1 ]]
    grep -Fq 'adt-train-export' "$scratch/train.log"
fi
