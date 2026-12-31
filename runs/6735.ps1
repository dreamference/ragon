# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# On Windows, server start tests do not depend on the box having the Advisor service.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6735' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'ragon-rs', 'docs')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 10 @(
            'tests/test_server_start_refusals.py::test_a_stop_disarms_the_watchdog_once_the_container_is_gone',
            'tests/test_sglang_served_context.py::test_a_start_that_serves_its_setting_says_nothing_of_it',
            'tests/test_docs_privacy_facts.py::test_the_setting_the_privacy_page_names_ends_a_start_without_the_check',
            'tests/test_flash_next_recipe.py::test_the_gate_admits_flash_next_on_its_own_figure_with_the_watchdog_on',
            'tests/test_vllm_server_start_env.py::test_a_record_that_cannot_be_made_stops_the_start_before_the_old_engine_goes')
    } finally { Set-Location $work }
}
