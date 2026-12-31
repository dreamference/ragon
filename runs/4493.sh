#!/usr/bin/env bash
# est_minutes=4 needs=none platform=linux scope=shared kit=none tools=cargo,git
# covers: the desk's tests start a script that no other test's child can still hold open for writing.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4493 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs/desk ragon-rs/safegit ragon-rs/airgapped ragon-rs/vectors
# Two of forty runs failed before. The race needs the whole library's tests beside each other.
for i in $(seq 100); do
    cargo test --manifest-path "$fixture/source/ragon-rs/desk/Cargo.toml" --lib > "$RUN_EVIDENCE/$i.log" 2>&1 || true
    if grep -q "Text file busy" "$RUN_EVIDENCE/$i.log"; then exit 1; fi
    for name in it_runs_the_environments_launcher_with_the_arguments_and_returns_its_status \
        a_signal_is_reported_as_the_shell_does; do
        grep -Fxq "test python::tests::$name ... ok" "$RUN_EVIDENCE/$i.log" || exit 1
    done
done
finish_run
