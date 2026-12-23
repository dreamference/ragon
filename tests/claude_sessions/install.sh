#!/usr/bin/env bash
# install.sh DIR: the clients of tests/test_gate_claude_sessions.py at their pinned releases, into DIR
# (npm runs no install scripts; nothing is written outside DIR but the package caches). The pins are
# the releases whose requests are in tests/fixtures/gate_ca0/requests.json: move them together.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
target=${1:?usage: install.sh DIR}
mkdir -p "$target/npm"
cp "$here/package.json" "$here/package-lock.json" "$here/loop.mjs" "$here/vscode.mjs" "$target/npm/"
(cd "$target/npm" && npm ci --ignore-scripts --no-audit --no-fund) &
npm=$!
python3 -m venv "$target/python"
"$target/python/bin/python" -m pip install --quiet --only-binary=:all: -r "$here/requirements.txt"
wait "$npm"
