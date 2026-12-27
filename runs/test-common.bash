#!/usr/bin/env bash
# Run with Bash 3.2 or newer.
set -euo pipefail

test_dir=$(cd "$(dirname "$0")" && pwd -P)
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
export RUN_REPO="$test_dir/.." RUN_PLATFORM=mac
export RUN_HEAD=0123456789012345678901234567890123456789
export RUN_EVIDENCE="$scratch/evidence"

cat > "$scratch/child.bash" <<'CHILD'
set -euo pipefail
source "$RUN_REPO/runs/common.bash"
start_run 1234 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
case "$1" in
    term) kill -TERM "$$" ;;
    hup) kill -HUP "$$" ;;
    int) kill -INT "$$" ;;
    unset) unset missing; printf '%s\n' "$missing" ;;
    missing-kit|wrong-kit|matching-kit)
        unset RUN_KIT
        if [[ $1 != missing-kit ]]; then
            RUN_KIT="$fixture/kit"
            mkdir "$RUN_KIT"
            kit_head=$RUN_HEAD
            if [[ $1 == wrong-kit ]]; then kit_head=1111111111111111111111111111111111111111; fi
            printf '{"head":"%s","platform":"mac"}\n' "$kit_head" > "$RUN_KIT/manifest.json"
        fi
        require_kit || exit 1
        ;;
    cleanup)
        cleanup_run() { printf '%s\n' cleaned > "$RUN_EVIDENCE/cleanup"; }
        kill -TERM "$$"
        ;;
    skipped|wrong-count|pass)
        case "$1" in
            skipped) printf '  3 passed (1s)\n  1 skipped\n' ;;
            wrong-count) printf '  2 passed (1s)\n' ;;
            pass) printf '  3 passed (1s)\n' ;;
        esac > "$fixture/tests.log"
        expect_playwright_passes "$fixture/tests.log" 3 || exit 1
        ;;
esac
finish_run
CHILD

expect() {
    local scenario=$1 expected=$2 rc=0 result=PASS last
    local run_issue=1234 run_head=$RUN_HEAD
    case "$scenario" in
        wrong-issue) run_issue=4321 ;;
        wrong-head) run_head=invalid ;;
    esac
    RUN_ISSUE=$run_issue RUN_HEAD=$run_head "$BASH" "$scratch/child.bash" "$scenario" \
        > "$scratch/out" 2>&1 || rc=$?
    if [[ $expected == 1 ]]; then
        result=FAIL
    fi
    last=$(tail -n 1 "$scratch/out")
    if [[ $rc != "$expected" ||
          $last != "RUN-RESULT issue=1234 result=$result platform=mac head=$run_head needs=none" ]]; then
        printf '%s: expected %s and exit %s, got exit %s\n' "$scenario" "$result" "$expected" "$rc" >&2
        tail -n 8 "$scratch/out" >&2
        return 1
    fi
}

expect term 1
expect hup 1
expect int 1
expect unset 1
expect wrong-issue 1
expect wrong-head 1
expect skipped 1
expect wrong-count 1
expect pass 0
expect missing-kit 1
expect wrong-kit 1
expect matching-kit 0
expect cleanup 1
test -s "$RUN_EVIDENCE/cleanup"
printf 'Bash %s: 13 receipt cases passed\n' "$BASH_VERSION"
