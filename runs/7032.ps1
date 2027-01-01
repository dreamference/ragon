# est_minutes=3 needs=none platform=windows scope=platform-specific tools=python3.11,pytest
# Tracker #7032: on Windows the kit's launcher refuses `ragon sync`, and the sync lifecycle test is skipped.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '7032' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $env:RAGON_E2E_RAGON = (Get-Item -LiteralPath (Join-Path (Require-Kit) 'bin/ragon.exe') -ErrorAction Stop).FullName
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'refused' 1 @('tests/test_sync_cli_lifecycle.py::test_sync_cli_is_refused_on_windows')
        # The whole file, as the issue runs it: nothing fails.
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        Invoke-Logged 'file.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'), 'tests/test_sync_cli_lifecycle.py')
    } finally { Set-Location $work }
}
