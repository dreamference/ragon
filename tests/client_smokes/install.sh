#!/usr/bin/env bash
# install.sh DIR: the four clients of tests/test_gate_client_smokes.py at their pinned releases, into
# DIR (npm runs no install scripts; nothing is written outside DIR but the package caches). The Codex
# CLI is the release Ragon is built from: change it in package.json, with its lock, when the `codex` pin
# moves. func-timeout, which OpenHands needs, is published as source only.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
target=${1:?usage: install.sh DIR}
mkdir -p "$target/npm"
cp "$here/package.json" "$here/package-lock.json" "$target/npm/"
(cd "$target/npm" && npm ci --ignore-scripts --no-audit --no-fund) &
npm=$!
python3 -m venv "$target/python"
"$target/python/bin/python" -m pip install --quiet --only-binary=:all: \
  --no-binary=func-timeout -r "$here/requirements.txt"
wait "$npm"
# `cline` and its platform package both name a program `cline`, and npm 10 then links neither.
(cd "$target/npm" && npm rebuild --ignore-scripts cline)
for program in npm/node_modules/.bin/{codex,cline,cn} python/bin/openhands; do
  test -x "$target/$program" || { echo "install.sh: $program is missing" >&2; exit 1; }
done
