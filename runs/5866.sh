#!/usr/bin/env bash
# est_minutes=3 needs=none
set -eu

platform=$(uname -s | tr '[:upper:]' '[:lower:]')
head=unknown
proof=
finish() {
  local status=$? result=FAIL
  if [[ -n $proof ]]; then rm -rf -- "$proof"; fi
  if [[ $status = 0 ]]; then result=PASS; else status=1; fi
  printf 'RUN-RESULT issue=5866 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
  exit "$status"
}
trap finish EXIT

cd -- "$(dirname -- "$0")/.."
head=${RUN_HEAD:-$(git rev-parse HEAD)}
[[ $head =~ ^[0-9a-f]{40}$ ]]
if [[ -e .git ]]; then [[ $(git rev-parse HEAD) == "$head" ]]; fi
proof=$(mktemp -d)

run_case() (
  cd -- "$1"
  if [[ ! -x node_modules/.bin/vitest ]]; then npm ci --ignore-scripts --no-audit --no-fund; fi
  npm test -- --maxWorkers=1 "$2" -t '#5866' --reporter=default --reporter=json --outputFile.json="$proof/result.json"
  node -e 'const r = require(process.argv[1]); process.exit(r.numPassedTests === 1 && r.numFailedTests === 0 ? 0 : 1)' "$proof/result.json"
  rm -- "$proof/result.json"
)

run_case desktop/ui src/AppEditor.test.tsx
run_case ide/vscode src/extension.test.ts
