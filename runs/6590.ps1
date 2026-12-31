# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6590' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 2 @(
        'tests/test_cli_controller_server_start.py::test_server_start_gives_the_engine_the_drafter_that_init_saved',
        'tests/test_server_start_ready.py::test_a_detached_load_interrupt_stops_the_new_container')
    } finally { Set-Location $work }
}
