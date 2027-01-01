#!/usr/bin/env bash
# est_minutes=15
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
result=FAIL
finish() {
    printf 'RUN-RESULT issue=7206 result=%s platform=linux-amd64 head=%s needs=none\n' "$result" "$head"
}
trap finish EXIT
if [[ $(uname -sm) != 'Linux x86_64' ]]; then
    echo 'Fixture requires an x86_64 Linux Docker build host.'
    exit 1
fi
umask 077
PYTHONPATH="$PWD" python3 -B runs/7206/proof.py
result=PASS
