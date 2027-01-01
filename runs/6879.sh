#!/usr/bin/env bash
# est_minutes=15 needs=none platform=linux scope=shared kit=none tools=git,python3.11
# Needs access to PyPI and room for the node wheel's dependencies.
# With RAGON_RELEASE_WHEEL set, check the exact wheel produced by the release build.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash"
start_run 6879 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
select_run_python

export HOME="$fixture/home" XDG_CONFIG_HOME="$fixture/config" XDG_DATA_HOME="$fixture/data"
export XDG_CACHE_HOME="$fixture/cache" XDG_STATE_HOME="$fixture/state"
export PIP_CONFIG_FILE=/dev/null
unset PYTHONPATH PYTHONHOME
mkdir -p "$HOME"

if [[ -n ${RAGON_RELEASE_WHEEL:-} ]]; then
    wheel=$(realpath -- "$RAGON_RELEASE_WHEEL")
else
    mkdir "$fixture/source"
    git -C "$RUN_REPO" archive "$RUN_HEAD" | tar -xf - -C "$fixture/source"
    "$RUN_PYTHON" -m venv "$fixture/build"
    "$fixture/build/bin/python" -m pip --isolated wheel --index-url https://pypi.org/simple \
        --no-deps --wheel-dir "$fixture/dist" "$fixture/source"
    wheels=("$fixture"/dist/*.whl)
    [[ ${#wheels[@]} == 1 && -f ${wheels[0]} ]]
    wheel=${wheels[0]}
fi

cd "$fixture"
"$RUN_PYTHON" -m venv "$fixture/node"
py="$fixture/node/bin/python"
"$py" -m pip --isolated install --index-url https://pypi.org/simple --upgrade pip
"$py" -m pip --isolated install --index-url https://pypi.org/simple --upgrade --no-cache-dir "$wheel"
"$py" -m pip --isolated check

# Check that a release with generated notes still schedules the wheel proof.
git -C "$RUN_REPO" show "$RUN_HEAD:.github/workflows/release-build.yml" |
    "$py" -c '
import sys

import yaml

jobs = yaml.safe_load(sys.stdin)["jobs"]
for name in ("python-dist", "python-node-wheel"):
    condition = jobs.get(name, {}).get("if")
    if condition != "${{ !failure() && !cancelled() }}":
        sys.exit(f"{name}: wrong release-notes skip condition: {condition!r}")
'

admin="$fixture/node/bin/ragon-admin"
export PATH="$fixture/node/bin:$PATH"
"$admin" --help
"$admin" node id
"$admin" host check --help
finish_run
