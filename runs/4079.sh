#!/usr/bin/env bash
# est_minutes=3
# Exercise provisioning with the isolated LAN fixture and the released target code.
set -euo pipefail
cd "$(dirname "$0")/.."
head=$(git rev-parse HEAD)
platform="$(uname -s)-$(uname -m)"
result=FAIL
temp=$(mktemp -d "$PWD/.forge-proof.XXXXXXXX")
finish() {
    rm -rf -- "$temp"
    printf 'RUN-RESULT issue=4079 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
}
trap finish EXIT
if [[ -z ${RAGON_RELEASED_ARCHIVE:-} ]]; then
    export RAGON_RELEASED_ARCHIVE="$temp/released.tar"
    git archive -o "$RAGON_RELEASED_ARCHIVE" v0.9.11.1 dreamference
fi
test -s "$RAGON_RELEASED_ARCHIVE"
tests=(tests/test_node_provision_forge_record.py tests/test_forge_provisioned_role.py tests/test_forge_mirrors.py)
if [[ ${1:-} == --run-job ]]; then
    ../../run-job python 0 "${tests[@]}" 2>&1 | tee "$temp/log"
else
    python3 -m pytest -q -rs "${tests[@]}" 2>&1 | tee "$temp/log"
fi
grep -Eq '[1-9][0-9]* passed' "$temp/log"
if grep -Eq '[0-9]+ (skipped|xfailed|xpassed)' "$temp/log"; then exit 1; fi
result=PASS
