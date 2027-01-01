# est_minutes=1 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6535' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $test = Join-Path $source 'tests/test_run_fixture_cleanup.py'
    $report = Join-Path $evidence 'pytest.xml'
    Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider', "--junitxml=$report", $test)
    $cases = @(([xml](Get-Content -Raw -LiteralPath $report)).SelectNodes('//testcase'))
    if ($cases.Count -ne 1 -or $cases[0].SelectSingleNode('error|failure|skipped')) {
        throw 'Expected one passed native fixture cleanup test'
    }
}
