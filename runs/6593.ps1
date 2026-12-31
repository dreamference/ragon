# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6593' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 2 @(
        'tests/test_codex_test_runner.py::test_ensure_nextest_handles_stamp_unsupported_target_network_error_and_valid_archive',
        'tests/test_codex_test_runner.py::test_codex_test_runner_ensure_nextest_refuses_a_member_without_file_content')
    } finally { Set-Location $work }
}
