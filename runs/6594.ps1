# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6594' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 2 @(
        'tests/test_advisor_stage_hello.py::test_a_reply_in_small_pieces_does_not_go_on_after_the_limit',
        'tests/test_advisor_stage_hello.py::test_a_slow_live_address_is_not_given_up_while_the_exchange_fits_the_limit[refuses]')
    } finally { Set-Location $work }
}
