#!/usr/bin/env bash
# est_minutes=2 needs=none platform=linux scope=shared kit=none
# A renewal by another ACME account than the certificate's, with the pinned lego on loopback.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case $(uname -s) in
        Darwin) export RUN_PLATFORM=mac ;;
        *) export RUN_PLATFORM=linux ;;
    esac
fi
issue=5708
export RUN_ISSUE=${RUN_ISSUE:-$issue}
export RUN_HEAD=${RUN_HEAD:-$(git -C "$RUN_REPO" rev-parse HEAD 2>/dev/null || printf 'unknown')}
own_evidence=
if [[ -z ${RUN_EVIDENCE:-} ]]; then
    own_evidence=$(mktemp -d)
    export RUN_EVIDENCE=$own_evidence
fi
cleanup_run() {
    if [[ -n $own_evidence ]]; then
        rm -rf -- "$own_evidence"
    fi
}
source "$RUN_REPO/runs/common.bash"
start_run "$issue" 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

cd "$RUN_REPO"
if [[ -n ${PYTHON:-} ]]; then
    run_python=$(command -v "$PYTHON") || exit 1
    export RUN_PYTHON=$run_python
    python3() { "$run_python" "$@"; }
else
    prepare_run_python
fi
run_pytest 2 tests/test_remote_public_certificate.py \
    -k 'test_a_refused_renewal_hint_is_tried_once_more_without_it and live' || exit 1
mkdir "$fixture/home"
if ! HOME="$fixture/home" PYTHONPATH="$RUN_REPO" python3 runs/5708.py > "$RUN_EVIDENCE/5708.log" 2>&1; then
    tail -n 20 "$RUN_EVIDENCE/5708.log"
    exit 1
fi
grep -E '^(public|relay) at' "$RUN_EVIDENCE/5708.log"
finish_run
