#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux,spark scope=shared kit=none tools=cargo
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5655 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
copy_source ragon-rs .github/workflows/messengers-e2e.yml
cd "$fixture/source"
# Use the same standalone bridge workspace as the messenger workflow.
sed -n '/cat > ragon-rs\/Cargo.toml/,/^          TOML$/s/^          //p' .github/workflows/messengers-e2e.yml | bash -e
cd ragon-rs
export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
cargo test -p ragon-chat -p ragon-signal --lib group_stop 2>&1 | tee "$RUN_EVIDENCE/group-stop.log"
grep -q '^test result: ok\. 3 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/group-stop.log"
grep -q '^test result: ok\. 2 passed; 0 failed; 0 ignored;' "$RUN_EVIDENCE/group-stop.log"

cargo test -p ragon-chat --test groups --test telegram_topics --test matrix 2>&1 | tee "$RUN_EVIDENCE/group-integration.log"
for test_name in \
    a_group_stop_does_nothing_with_the_messenger_groups_switch_off \
    group_stop_wecom_does_nothing_with_the_messenger_groups_switch_off \
    an_approval_is_asked_in_the_topic_of_its_task \
    a_named_member_gives_the_room_a_task_and_approves_it_with_a_reaction
do
    grep -Fxq "test $test_name ... ok" "$RUN_EVIDENCE/group-integration.log"
done
finish_run
