#!/usr/bin/env bash
# est_minutes=5 needs=none
set -uo pipefail
result=FAIL
scratch=
finish() {
    if [[ -n $scratch ]]; then
        rm -rf -- "$scratch"
    fi
    printf 'RUN-RESULT issue=5390 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)" "$(git rev-parse HEAD 2>/dev/null)"
}
trap finish EXIT
cd "$(dirname "$0")/.." || exit 1
scratch=$(mktemp -d) || exit 1
# The launcher manifest needs the Codex workspace. The scheduler has its own workspace.
git archive HEAD ragon-rs | tar -xf - -C "$scratch" || exit 1
rm -- "$scratch/ragon-rs/Cargo.toml" || exit 1
out=$(cargo test --manifest-path "$scratch/ragon-rs/automations-sched/Cargo.toml" -j "${CARGO_BUILD_JOBS:-4}" \
    --test api -- --include-ignored bare_repository \
    discard_still_removes_a_worktree_whose_submodule_was_never_checked_out 2>&1)
status=$?
printf '%s\n' "$out"
if [[ $status == 0 ]] && grep -q '^test result: ok\. 7 passed;' <<<"$out"; then
    result=PASS
    exit 0
fi
exit 1
