# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# A Windows node refuses a job before it builds a bubblewrap command line, so the four tests of
# that command line are skipped there and none of them fails.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6775' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'ragon-rs', 'docs')
    Set-Location $checkout
    try {
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $env:PYTHONDONTWRITEBYTECODE = '1'
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        # The reason for the skip: should this node ever run jobs, this proof fails.
        Invoke-Logged 'refusal.log' $python @('-c',
            'import sys; from dreamference.node.node_job import NodeJob; r = NodeJob.sandbox_blocker(); print(ascii(r)); sys.exit(0 if r else 1)')
        $report = Join-Path $evidence 'pytest.xml'
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'), '--junitxml', $report,
            'tests/test_node.py::test_the_sandbox_program_comes_only_from_an_absolute_path_entry',
            'tests/test_node.py::test_the_sandbox_writes_only_the_worktree_hides_the_home_folder_and_the_gpu')
        [xml]$xml = Get-Content -LiteralPath $report -Raw
        $cases = @($xml.SelectNodes('//testcase'))
        $reason = "bubblewrap's command line is built on Linux only"
        $skipped = @($xml.SelectNodes('//testcase/skipped[@type="pytest.skip"]') | Where-Object { $_.message -ceq $reason })
        if ($cases.Count -ne 4 -or $skipped.Count -ne 4) {
            throw "Expected 4 cases skipped for the Linux-only command, found $($cases.Count) cases, $($skipped.Count) expected skips"
        }
    } finally { Set-Location $work }
}
