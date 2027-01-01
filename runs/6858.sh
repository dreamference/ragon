#!/usr/bin/env bash
# est_minutes=10 needs=none platform=linux,spark scope=shared tools=python3.11,cargo
# covers: Paired Matrix and Telegram chats get the model's answer on a node with accounts, through the built ragon, also under the node's supervisor.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6858 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
if [[ $(git -C "$RUN_REPO" rev-parse --verify HEAD) != "$RUN_HEAD" ]]; then
    printf '%s\n' 'The harness checkout must match RUN_HEAD.' >&2
    exit 1
fi
require_kit || exit 1
RAGON_MESSENGER_BIN=$(linux_launcher) || exit 1
# With the gate on, a missing executable fails here instead of being skipped.
export RAGON_MESSENGER_BIN RAGON_RELEASE_GATE=1
prepare_run_python || exit 1
cd "$RUN_REPO"
# A Linux kit has no supervisor: its launcher offers `ragon server` on Windows and macOS only.
if [[ -z ${RAGON_SUPERVISOR_BIN:-} ]]; then
    target=${CARGO_TARGET_DIR:-$fixture/target}
    # Without the launcher's manifest above the crates, which inherits from the Codex workspace.
    cp -R ragon-rs "$fixture/" || exit 1
    rm "$fixture/ragon-rs/Cargo.toml" || exit 1
    (cd "$fixture/ragon-rs/supervisor" &&
        export RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= &&
        cargo build -j "${CARGO_BUILD_JOBS:-4}" --target-dir "$target" \
            --bin ragon-supervisor --bin ragon-standin-engine) || exit 1
    export RAGON_SUPERVISOR_BIN=$target/debug/ragon-supervisor
fi
run_pytest 7 tests/test_messenger_bound_round_trip.py \
    tests/test_messenger_node.py::test_the_tap_waits_for_the_app_server_and_closes_its_loop \
    tests/test_messenger_bound_fixture.py::test_the_accounts_service_ends_when_its_set_up_fails_and_when_the_test_is_over || exit 1
finish_run
