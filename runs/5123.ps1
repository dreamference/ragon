# est_minutes=2 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest,pwsh
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '5123' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'install.ps1', 'ragon-rs/remote-node/tests/fixtures', 'ragon-rs/src/node_update.rs', 'ragon-rs/node-locator/src/lib.rs')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 17 @(
        'tests/test_advisor_chain.py::test_status_with_the_switch_on_and_nothing_set_up_names_the_chain_program',
        'tests/test_advisor_real.py::test_a_mac_is_asked_for_the_start_of_a_process_whatever_the_path_holds',
        'tests/test_forge_bind.py::test_forge_leaves_out_interfaces_denied_by_the_running_avahi',
        'tests/test_night_cli_real.py::test_night_autofill_cli_dry_run_and_fill_on_scratch_git_repo_with_todo_and_failing_test',
        'tests/test_service_port_conflicts.py::test_gmail_port_hold_matches_the_listener',
        'tests/test_remote_records.py::test_the_control_planes_configuration_is_not_written_without_a_usable_secret',
        'tests/test_removed_runners.py::test_the_advisor_asks_the_native_server_without_the_old_name',
        'tests/test_removed_runners.py::test_admin_says_it_once_and_keeps_the_choice',
        'tests/test_admin_jobs.py::test_cancel_of_an_uncontained_job_says_its_processes_may_still_run[macos]',
        'tests/test_install_node_ps1.py::test_an_uninstall_offers_the_old_memory_last',
        'tests/test_install_node_ps1.py::test_the_node_install_hands_the_host_setup_to_the_placed_ragon')
    } finally { Set-Location $work }
}
