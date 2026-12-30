#!/usr/bin/env bash
# est_minutes=15
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
head=$(git rev-parse HEAD)
platform=$(uname -s | tr '[:upper:]' '[:lower:]')
result=FAIL
finish() {
    printf 'RUN-RESULT issue=5862 result=%s platform=%s head=%s needs=none\n' \
        "$result" "$platform" "$head"
    [[ "$result" == PASS ]] || exit 1
}
trap finish EXIT

python=${PYTHON:-python3}
if [[ -z "${PYTHON:-}" && -x .venv/bin/python ]]; then
    python=.venv/bin/python
fi

"$python" -m pytest -q tests/test_porttests_collision.py
"$python" -m pytest -q -n 6 --dist worksteal \
    tests/test_accounts_enterprise_brokers.py \
    tests/test_accounts_enterprise_browser.py \
    tests/test_accounts_page_browser.py \
    tests/test_accounts_page_phone_and_must_change_browser.py \
    tests/test_accounts_signin_browser.py \
    tests/test_accounts_signin_company_browser.py \
    tests/test_admin_developer_browser.py \
    tests/test_admin_member_job_browser.py \
    tests/test_admin_pages_browser.py \
    tests/test_admin_placement_browser.py \
    tests/test_admin_signin_page_browser.py \
    tests/test_admin_support_bundle_browser.py \
    tests/test_admin_ui_contract.py \
    tests/test_amd_linux_release_check.py \
    tests/test_advisor_link_server.py \
    tests/test_advisor_real.py \
    tests/test_advisor_shipped.py \
    tests/test_ask_conformance_run.py \
    tests/test_cli_sidecar_real_commands.py \
    tests/test_cluster_door.py \
    tests/test_e2e_node_pair.py \
    tests/test_e2e_remote_session.py \
    tests/test_egress_audit.py \
    tests/test_firefox_extension_idle.py \
    tests/test_forge_backup.py \
    tests/test_forge_oauth_client.py \
    tests/test_forge_private.py \
    tests/test_forge_signin_browser.py \
    tests/test_forge_windows_scripts.py \
    tests/test_front_door.py \
    tests/test_google_service_origin.py \
    tests/test_invite_page_browser.py \
    tests/test_mac_image_daemon_real.py \
    tests/test_mac_sidecars_health.py \
    tests/test_messenger_round_trip.py \
    tests/test_model_gate.py \
    tests/test_model_gate_claude.py \
    tests/test_model_gate_router.py \
    tests/test_model_gate_tls.py \
    tests/test_native_service_port_conflicts.py \
    tests/test_node_report.py \
    tests/test_phone_page_browser.py \
    tests/test_port_claim.py \
    tests/test_porttests_collision.py \
    tests/test_remote_conform_t2_t10.py \
    tests/test_remote_conform_t5.py \
    tests/test_remote_conform_t8_t9.py \
    tests/test_remote_conform_thread_reviewer.py \
    tests/test_remote_control_box_proof.py \
    tests/test_remote_control_t15.py \
    tests/test_remote_enrolment.py \
    tests/test_remote_enrolment_wire.py \
    tests/test_remote_public_route_real_haproxy.py \
    tests/test_remote_public_web_switch.py \
    tests/test_remote_revoke_wire.py \
    tests/test_remote_tunnel_real_ssh.py \
    tests/test_service_port_conflicts.py \
    tests/test_settings_page_browser.py \
    tests/test_sidecar_conformance.py \
    tests/test_sync_cli_lifecycle.py \
    tests/test_web_user_service.py

result=PASS
