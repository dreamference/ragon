#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux,spark scope=shared tools=python3.11,cargo
# covers: An answer that ragon web took reaches the app-server though the bridge goes at once, the old pairing's link waits for it, and a card of an earlier pairing stays declined after the chat was paired again, five times, through the built ragon.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 6940 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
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
# The fault is a race of the old link's end with its last answer. Each repeat keeps its own evidence.
evidence=$RUN_EVIDENCE
for number in 1 2 3 4 5; do
  mkdir -p "$evidence/$number"
  RUN_EVIDENCE="$evidence/$number" run_pytest 1 \
    tests/test_messenger_approvals.py::test_a_telegram_card_of_an_earlier_pairing_runs_nothing || exit 1
done

# Both halves of it with the race decided: the relay's writer stands still, and the bridge hears nothing yet.
copy_source ragon-rs contracts
# These crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
export RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER=
cd "$fixture/source/ragon-rs"
run_case() {
  local crate=$1 name=$2
  shift 2
  cargo test --release --manifest-path "$crate/Cargo.toml" "$@" "$name" -- --exact 2>&1 | tee "$evidence/${name##*::}.log" || return 1
  expect_cargo_pass "$evidence/${name##*::}.log" "$name"
}
run_case web relay::tests::an_answer_that_was_taken_reaches_the_app_server_though_the_page_goes_at_once --lib || exit 1
run_case chat the_link_of_a_replaced_binding_waits_until_its_decline_arrived --test accounts || exit 1
run_case chat the_link_of_a_replaced_binding_waits_until_a_pressed_decline_arrived --test accounts || exit 1
finish_run
