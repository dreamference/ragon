# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# The subprocess adapter and the Advisor's model-server guard use only test fixtures.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '7098' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'ragon-rs', 'docs')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 2 @(
            'tests/test_fake_docker.py::test_windows_adapter_sends_tuple_commands_to_fake_docker',
            'tests/test_advisor_serve_only.py::test_setup_stops_the_guard_of_the_model_server_after_the_server')
    } finally { Set-Location $work }
}
