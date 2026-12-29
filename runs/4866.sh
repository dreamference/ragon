#!/usr/bin/env bash
# est_minutes=8 needs=none platform=linux scope=shared kit=none tools=cargo,python3.11
# covers: the model gate, the services beside it, the node's doors, the public page and the watchdog end when a port is taken, and leave what runs alone.
set -euo pipefail
[[ -n ${RUN_REPO:-} ]] || exit 1
source "$RUN_REPO/runs/common.bash" || exit 1
start_run 4866 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1

copy_source ragon-rs contracts dreamference
# These leaf crates build outside the Codex workspace.
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
(
    cd "$fixture/source/ragon-rs"
    cargo build --manifest-path remote-node/Cargo.toml --example cluster_node
    cargo build --manifest-path web/Cargo.toml --example sidecar_conformance
    cargo build --manifest-path watchdog/Cargo.toml --bin ragon-primary-watchdog
    # A port lost while the program is already on duty is said once and tried again.
    cargo test --manifest-path web/Cargo.toml --test public_wiring a_tls_port_lost
    cargo test --manifest-path watchdog/Cargo.toml --lib a_page_port_lost
) 2>&1 | tee "$RUN_EVIDENCE/build.log"
[[ $(grep -c '^test result: ok. 1 passed;' "$RUN_EVIDENCE/build.log") == 2 ]] || exit 1
built="$CARGO_TARGET_DIR/debug"
# The example enters the shipped `ragon web` command line, without the word `web`.
printf '#!/bin/sh\nshift\nexec %s "$@"\n' "$built/examples/sidecar_conformance" > "$fixture/ragon"
chmod +x "$fixture/ragon"

use_empty_docker || exit 1
prepare_run_python || exit 1
cd "$RUN_REPO"
export RAGON_CLUSTER_NODE="$built/examples/cluster_node" RAGON_TEST_BIN="$fixture/ragon"
export RAGON_WEB_SIDECAR_EXAMPLE="$built/examples/sidecar_conformance"
export RAGON_PRIMARY_WATCHDOG_BINARY="$built/ragon-primary-watchdog"
python3 -m pytest -q -rs -p no:cacheprovider \
    tests/test_native_service_port_conflicts.py::test_native_doors_unwind_together \
    tests/test_native_service_port_conflicts.py::test_public_web_port_conflict \
    tests/test_native_service_port_conflicts.py::test_web_startup_with_occupied_public_http \
    tests/test_native_service_port_conflicts.py::test_watchdog_with_occupied_status_port \
    'tests/test_service_port_conflicts.py::test_occupied_second_port[gate-link]' \
    tests/test_service_port_conflicts.py::test_server_start_with_occupied_gate \
    tests/test_service_port_conflicts.py::test_diffusion_manager_with_occupied_port \
    tests/test_service_port_conflicts.py::test_gate_bridge_port \
    tests/test_sidecar_port_publication.py \
    'tests/test_port_claim.py::test_a_second_service_on_the_same_ports_ends_and_the_first_serves_on[gate-link]' \
    tests/test_port_claim.py::test_a_second_server_start_that_fails_leaves_the_running_gate \
    tests/test_port_claim.py::test_a_gate_is_not_replaced_when_a_stranger_has_the_port_on_a_docker_network \
    tests/test_port_claim.py::test_a_container_whose_sockets_nobody_shows_proves_nothing \
    tests/test_port_claim.py::test_a_listener_table_that_cannot_be_read_proves_nothing \
    tests/test_port_claim.py::test_an_engine_of_another_user_is_replaced_when_its_container_shows_the_socket \
    tests/test_port_claim.py::test_only_the_container_this_start_made_is_removed \
    tests/test_port_claim.py::test_a_diffusion_start_says_what_became_of_its_service \
    tests/test_port_claim.py::test_a_diffusion_service_without_its_port_loads_no_model \
    tests/test_port_claim.py::test_windows_denies_a_port_that_another_program_holds_alone \
    2>&1 | tee "$RUN_EVIDENCE/services.log"
grep -Eq '^43 passed' "$RUN_EVIDENCE/services.log" || exit 1
finish_run
