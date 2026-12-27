#!/usr/bin/env bash
# est_minutes=75
# Linux CPU build host, with the pinned submodule, development Python environment, Cargo and npm.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
work=$(mktemp -d)
finish() {
    local status=$? result=FAIL
    if (( status == 0 )); then result=PASS; fi
    rm -rf -- "$work"
    echo "RUN-RESULT issue=4931 result=$result platform=$platform head=$head needs=none"
    if (( status != 0 )); then exit 1; fi
}
trap finish EXIT
command -v openssl >/dev/null
python -m pytest -q --basetemp "$work/pytest" \
    tests/test_as_team.py::test_every_tracked_path_has_an_owner_of_its_own_or_from_its_folder \
    tests/test_secondary_pairing.py::test_new_request_explains_primary_refusal \
    tests/test_node_pairing.py::test_retry_of_interrupted_push_preserves_only_preexisting_pin \
    tests/test_remote_public_web_name.py::test_explicit_empty_service_is_passed_through_not_dropped

for package in desktop/ui desktop/electron ide/vscode; do
    (
        cd "$package"
        npm ci --no-audit --no-fund
        case "$package" in
            desktop/ui) npm test -- src/admin/pages/nodes/pairing/pairing.test.ts src/admin/pages/nodes/nodesControls.test.tsx src/account.test.ts ;;
            desktop/electron) npm test -- src/account.test.ts src/ipc-account.test.ts ;;
            ide/vscode) npm test -- src/account.test.ts ;;
        esac
    )
done

# Export the checkout under test. A previous head's launcher cannot supply this proof.
python - "$work" <<'PY'
import os
from pathlib import Path
import sys
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder

work = Path(sys.argv[1])
export = str(work / "source")
if not Builder.prepare_source(export):
    sys.exit("Could not export the pinned workspace")
v8 = Builder.fetch_rusty_v8(export)
if not v8:
    sys.exit("Could not prepare the workspace's V8 inputs")
with (work / "cargo-env").open("w") as out:
    import shlex
    for name, value in v8.items():
        out.write(f"export {name}={shlex.quote(str(value))}\n")
PY
source "$work/cargo-env"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$work/target}"
manifest="$work/source/codex-rs/Cargo.toml"
run_rust() {
    cargo test --release --manifest-path "$manifest" "$@" -- --nocapture 2>&1 | tee "$work/cargo.log"
    grep -Eq '^test result: ok\. [1-9][0-9]* passed' "$work/cargo.log"
    if grep -Fq 'no openssl on this machine: not run' "$work/cargo.log"; then return 1; fi
}
run_rust -p ragon-launcher --lib a_primary_is_reached_at_its_door_while_its_model_port_is_closed
run_rust -p ragon-launcher --lib a_replaced_primary_stops_every_client_with_one_question_and_a_renewed_one_does_not
run_rust -p ragon-launcher --test overlay_session a_primary_whose_model_port_is_closed_is_reached_at_its_door_over_the_vpn
run_rust -p ragon-remote-node --lib a_request_the_primary_does_not_take_is_not_waited_for
run_rust -p ragon-web-server --lib phone_reports_the_local_listener_and_node_door_separately
run_rust -p ragon-web-server --test admin_jobs pairing
cp -R "$root/ragon-rs/names" "$work/names"
manifest="$work/names/Cargo.toml"
run_rust --lib ordinary_words_are_available_and_mail_policy_names_are_reserved
run_rust --lib documentation_and_relay_prefixes_are_unavailable
run_rust --test client_recovery
run_rust --test tls standalone_name_uses_userprofile_and_refuses_extra_words
