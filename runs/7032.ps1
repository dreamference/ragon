# est_minutes=3 needs=none platform=windows scope=platform-specific tools=python3.11,pytest,tar.exe
# Tracker #7032: on Windows the kit's launcher refuses `ragon sync`, and the sync lifecycle test is skipped.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '7032' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $env:RAGON_E2E_RAGON = (Get-Item -LiteralPath (Join-Path (Require-Kit) 'bin/ragon.exe') -ErrorAction Stop).FullName
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $report = Join-Path $evidence 'sync-lifecycle.xml'
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        $env:PYTHONDONTWRITEBYTECODE = '1'
        Invoke-Logged 'file.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'), '--junitxml', $report,
            'tests/test_sync_cli_lifecycle.py')
        [xml]$xml = Get-Content -LiteralPath $report -Raw
        $cases = $xml.SelectNodes('//testcase')
        $refused = $xml.SelectNodes('//testcase[@name="test_sync_cli_is_refused_on_windows"][not(skipped or failure or error)]')
        $lifecycle = $xml.SelectNodes('//testcase[@name="test_sync_cli_applies_hub_actions_to_saved_session"]/skipped[@type="pytest.skip"]')
        if ($cases.Count -ne 2 -or $refused.Count -ne 1 -or $lifecycle.Count -ne 1) {
            throw 'Expected the Windows refusal to pass and the lifecycle to skip (see file.log)'
        }
    } finally { Set-Location $work }
}
