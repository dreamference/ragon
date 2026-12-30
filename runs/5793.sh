#!/usr/bin/env bash
# est_minutes=12 needs=none platform=linux,mac,spark scope=shared kit=none tools=git,cargo
# Daily schedule after changing the local time zone.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
export RUN_REPO=${RUN_REPO:-$root}
if [[ -z ${RUN_PLATFORM:-} ]]; then
    case $(uname -s) in
        Darwin) export RUN_PLATFORM=mac ;;
        *) export RUN_PLATFORM=linux ;;
    esac
fi
issue=5793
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
copy_source ragon-rs
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$fixture/target"}
name=daily_rule_moves_with_machine_timezone_without_restarting
cargo test --manifest-path "$fixture/source/ragon-rs/automations-sched/Cargo.toml" --test scheduler -- --exact "$name" 2>&1 | tee "$RUN_EVIDENCE/scheduler.log"
expect_cargo_pass "$RUN_EVIDENCE/scheduler.log" "$name"
finish_run
