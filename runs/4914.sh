#!/usr/bin/env bash
# est_minutes=2 needs=none platform=spark,linux kit=none
# Work package #4914, the node package's part (#3866): a purge beside the setup's own download, and an entry that is exchanged
# at its deletion. Only the named tests: another test of these files reaches the system's firewall (#4423).
# PYTHON names an interpreter with this checkout and its `dev` extra installed. The native part is runs/4914.ps1.
set -u
cd "$(dirname "$0")/.." || exit 1
# The runner names the commit and the platform; by hand they are read here.
head=${RUN_HEAD:-$(git rev-parse HEAD 2>/dev/null || echo unknown)}
platform=${RUN_PLATFORM:-$([[ $(uname -m) == aarch64 ]] && echo spark || echo linux)}
log=$(mktemp) || exit 1
trap 'rm -f -- "$log"' EXIT
result=FAIL
# Seven cases: one that is gone, skipped or renamed is no pass.
if "${PYTHON:-python3}" -m pytest -q -p no:cacheprovider \
    tests/test_advisor_real.py::test_a_purge_during_the_download_ends_it \
    tests/test_advisor_command.py::test_an_entry_exchanged_at_its_deletion_is_kept >"$log" 2>&1 &&
    grep -Eq '^(=+ )?7 passed( in |,? [0-9]+ warnings? in )' "$log"; then
    result=PASS
fi
tail -n 25 "$log"
printf 'RUN-RESULT issue=4914 result=%s platform=%s head=%s needs=none\n' "$result" "$platform" "$head"
[[ $result == PASS ]]
