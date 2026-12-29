#!/usr/bin/env bash
# est_minutes=25 needs=none platform=linux scope=shared kit=none
# covers: service bind and publication advice, web port retry, image search settings, node leave, and the memory guard
set -euo pipefail
fail() { exit 1; }
[[ -n ${RUN_REPO:-} ]] || fail
source "$RUN_REPO/runs/common.bash" || fail
start_run 4867 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || fail

copy_source ragon-rs contracts dreamference sidecars/voice
rm "$fixture/source/ragon-rs/Cargo.toml"
export CARGO_TARGET_DIR="$fixture/target" CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
# Enter the same chat command as the launcher without building the Codex workspace.
mkdir -p "$fixture/source/ragon-rs/chat/examples"
cat > "$fixture/source/ragon-rs/chat/examples/service_ports.rs" <<'RUST'
use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let environment = ragon_chat::Environment {
        codex_home: home.join(".ragon"),
        home,
        ragon: std::env::current_exe().unwrap(),
        accounts: None,
    };
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    std::process::exit(ragon_chat::run_cli(&args, environment).await);
}
RUST
(
    cd "$fixture/source/ragon-rs"
    cargo build --manifest-path remote-node/Cargo.toml --example cluster_node
    cargo build --manifest-path web/Cargo.toml --example sidecar_conformance
    cargo test --manifest-path web/Cargo.toml --test primary_only \
        a_single_node_retries_when_its_port_is_taken -- --exact \
        2>&1 | tee "$RUN_EVIDENCE/web-retry.log"
    expect_cargo_pass "$RUN_EVIDENCE/web-retry.log" a_single_node_retries_when_its_port_is_taken || fail
    cargo build --manifest-path chat/Cargo.toml --example service_ports --bin ragon-kakao-relay
    cargo build --manifest-path watchdog/Cargo.toml --bin ragon-primary-watchdog
    cargo build --manifest-path names/Cargo.toml --bin ragon-names-service
    cargo build --manifest-path search-service/Cargo.toml --bin ragon-search-service
    cargo build --manifest-path image-search/Cargo.toml --bin ragon-image-search
    cargo build --manifest-path signal/Cargo.toml --bin ragon-signal
    cmake -S ../sidecars/voice -B "$fixture/voice" -DVOICE_VULKAN=OFF
    cmake --build "$fixture/voice" --parallel 4
) 2>&1 | tee "$RUN_EVIDENCE/build.log"

built="$CARGO_TARGET_DIR/debug"
cat > "$fixture/ragon" <<EOF_WRAPPER
#!/bin/sh
service=\$1
shift
case \$service in
    web) exec "$built/examples/sidecar_conformance" "\$@" ;;
    chat) exec "$built/examples/service_ports" "\$@" ;;
    *) exit 2 ;;
esac
EOF_WRAPPER
chmod +x "$fixture/ragon"
export RAGON_TEST_BIN="$fixture/ragon" RAGON_CLUSTER_NODE="$built/examples/cluster_node"
export RAGON_WEB_SIDECAR_EXAMPLE="$built/examples/sidecar_conformance"
export RAGON_NAMES_SERVICE_BINARY="$built/ragon-names-service"
export RAGON_SEARCH_SERVICE_BINARY="$built/ragon-search-service"
export RAGON_SIGNAL_BINARY="$built/ragon-signal" RAGON_IMAGE_SEARCH_BINARY="$built/ragon-image-search"
export RAGON_KAKAO_RELAY_BINARY="$built/ragon-kakao-relay" RAGON_VOICE_BINARY="$fixture/voice/bin/ragon-voice"
export RAGON_PRIMARY_WATCHDOG_BINARY="$built/ragon-primary-watchdog"

use_empty_docker || fail
prepare_run_python Pillow || fail
cd "$RUN_REPO"
run_pytest 51 \
    tests/test_service_port_conflicts.py::test_occupied_service_port \
    tests/test_service_port_conflicts.py::test_occupied_second_port \
    tests/test_service_port_conflicts.py::test_auto_port_exhaustion \
    tests/test_sidecar_port_publication.py::test_failed_port_publication \
    tests/test_native_service_port_conflicts.py::test_native_listener_conflict \
    tests/test_native_service_port_conflicts.py::test_native_sidecar_conflict \
    tests/test_native_service_port_conflicts.py::test_relay_unwinds_on_port_conflict \
    tests/test_native_service_port_conflicts.py::test_matrix_sidecar_health_conflict \
    tests/test_native_service_port_conflicts.py::test_public_web_port_conflict \
    tests/test_native_service_port_conflicts.py::test_native_accounts_forwarder_port_conflict \
    tests/test_native_service_port_conflicts.py::test_native_doors_unwind_together \
    tests/test_native_service_port_conflicts.py::test_watchdog_with_occupied_status_port \
    tests/test_native_service_port_conflicts.py::test_web_startup_with_occupied_public_http \
    tests/test_image_search_service.py::test_serve_reads_the_secret_file_and_binds_the_configured_host \
    tests/test_node_leave.py::test_a_leave_that_stops_halfway_is_repeated \
    tests/test_advisor_serve_only.py::test_a_stop_leaves_the_guard_of_a_server_that_another_command_starts
finish_run
