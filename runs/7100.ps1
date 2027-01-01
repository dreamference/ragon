# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# The tests install FakeDocker in a temporary directory, then remove it from PATH.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '7100' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'ragon-rs', 'docs')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 3 @(
            'tests/test_advisor_serve_only.py::test_windows_docker_adapter_respects_the_absent_client',
            'tests/test_advisor_serve_only.py::test_a_setup_without_the_docker_client_loads_nothing',
            'tests/test_advisor_serve_only.py::test_a_mac_without_docker_loads_its_stage')
    } finally { Set-Location $work }
}
