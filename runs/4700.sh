#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none
# Cargo resolves the staged manifests by path before platform-specific compilation.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 4700 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

export RUNNER_TEMP="$fixture/runner"
export CARGO_TARGET_DIR="$fixture/target"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}
mkdir "$RUNNER_TEMP"
# The step copies crates and writes beside them; RUN_REPO is read only.
copy_source .github ragon-rs contracts
python3 - "$RUN_REPO/.github/workflows/windows.yml" > "$fixture/step.sh" <<'PY'
import sys
import yaml

with open(sys.argv[1]) as workflow:
    steps = yaml.safe_load(workflow)["jobs"]["tools"]["steps"]
step, = [s for s in steps if s.get("name") == "Test the launcher's standalone crates"]
if step.get("shell") != "bash":
    raise ValueError("Expected the standalone crate gate to use Bash")
print(step["run"])
PY
(cd "$fixture/source" && bash -e -o pipefail "$fixture/step.sh") > "$RUN_EVIDENCE/standalone.log" 2>&1 || {
    tail -30 "$RUN_EVIDENCE/standalone.log" >&2
    exit 1
}
for crate in airgapped node-locator skills model-transfer; do
    test -f "$RUNNER_TEMP/$crate/Cargo.toml"
done
# Confirm the resolved dependency comes from the staged sibling.
cargo metadata --format-version 1 --manifest-path "$RUNNER_TEMP/skills/Cargo.toml" > "$fixture/metadata.json"
python3 - "$fixture/metadata.json" "$RUNNER_TEMP" <<'PY'
import json
from pathlib import Path
import sys

with open(sys.argv[1]) as metadata:
    graph = json.load(metadata)
root, = [n for n in graph["resolve"]["nodes"] if n["id"] == graph["resolve"]["root"]]
dependency, = [p for p in graph["packages"]
               if p["id"] in root["dependencies"] and p["name"] == "ragon-safegit"]
if Path(dependency["manifest_path"]).resolve() != Path(sys.argv[2], "safegit", "Cargo.toml").resolve():
    raise ValueError("skills resolved safegit outside the staged standalone crates")
PY
finish_run
