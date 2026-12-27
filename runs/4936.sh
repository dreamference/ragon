#!/usr/bin/env bash
# est_minutes=10
# Cloud tasks, the cluster upgrade and node copies: each one finishes or shows its error. A Linux host
# with the development Python environment; the tests bring every fixture, and nothing outside is asked.
# PYTHON names the interpreter.
set -euo pipefail

cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4936 result=$result platform=$platform head=$head needs=none"
    if [[ $result == FAIL ]]; then exit 1; fi
}
trap finish EXIT

"${PYTHON:-python}" -m pytest -q -rs -p no:cacheprovider --basetemp "$work/pytest" \
    tests/test_cloud_store_claims.py \
    tests/test_model_gate_cloud_task_store_edges.py \
    tests/test_model_gate_cloud_state_edges.py \
    tests/test_model_gate_exec_registry.py \
    tests/test_model_gate_claude_web.py \
    tests/test_cluster_upgrade.py \
    tests/test_node_primary_only.py \
    tests/test_node_branches.py \
    tests/test_node.py
