#!/usr/bin/env bash
# est_minutes=30 needs=none platform=linux scope=shared kit=none tools=git,node,npm,python3.11,pytest
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 5564 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python

checked() {
    local name=$1
    shift
    "$@" > "$RUN_EVIDENCE/$name.log" 2>&1 || {
        tail -n 25 "$RUN_EVIDENCE/$name.log" >&2
        return 1
    }
}

# The Python policy tests read the Git index. Build in a separate, clean export.
cd "$RUN_REPO"
checked owners "$RUN_PYTHON" -m pytest -q \
    tests/test_as_team.py::test_every_tracked_path_has_an_owner_of_its_own_or_from_its_folder
checked policy "$RUN_PYTHON" -m pytest -q \
    tests/test_dependency_locks.py tests/test_desktop_runner_guards.py
git archive "$RUN_HEAD" | tar -xf - -C "$fixture"
cd "$fixture/desktop/ui"
checked ui-install npm ci --ignore-scripts --no-audit --no-fund
checked ui-build npm run build

cd "$fixture/desktop/electron"
checked electron-install npm ci --ignore-scripts --no-audit --no-fund
test ! -e node_modules/electron/path.txt
checked electron-runtime npm run setup:electron
test -x "node_modules/electron/dist/$(cat node_modules/electron/path.txt)"
checked electron-typecheck npm run typecheck
checked electron-build npm run package
checked electron-test npm test -- --maxWorkers=4

cd "$fixture/ide/vscode"
checked vscode-install npm ci --ignore-scripts --no-audit --no-fund
checked vscode-typecheck npm run typecheck
# The package script builds and runs the full suite against the generated VSIX.
checked vscode-build-and-test env VITEST_MAX_WORKERS=4 npm run package
checked vscode-signer node_modules/@vscode/vsce-sign/bin/vsce-sign generatemanifest \
    --package ./*.vsix --output "$fixture/vscode.signature.manifest"
test -s "$fixture/vscode.signature.manifest"

cd "$fixture/desktop/ui"
ui_shards=()
for shard in 1 2 3 4; do
    checked "ui-test-$shard" npm test -- --maxWorkers=1 "--shard=$shard/4" &
    ui_shards+=("$!")
done
ui_status=0
for shard_pid in "${ui_shards[@]}"; do
    wait "$shard_pid" || ui_status=1
done
test "$ui_status" -eq 0
finish_run
