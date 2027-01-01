# est_minutes=10 needs=none platform=windows scope=platform-specific tools=python3.11
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '7090' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $env:RAGON_CONFORM_RAGON = (Get-Item -LiteralPath (Join-Path $kit 'bin/ragon.exe')).FullName
    $env:RAGON_REQUIRE_CONFORM = '1'
    $checkout = Copy-RunSource @('tests', 'dreamference', 'pyproject.toml', 'setup.py')
    $bootstrap = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $venv = Join-Path $fixture 'venv'
    Invoke-Logged 'venv.log' $bootstrap @('-m', 'venv', $venv)
    $python = Join-Path $venv 'Scripts/python.exe'
    Invoke-Logged 'pip.log' $python @('-m', 'pip', 'install', 'pytest', 'requests', 'pyyaml', 'toml', 'rich', 'argon2-cffi', 'cryptography', 'numpy')
    $report = Join-Path $evidence 'rollout.xml'
    Push-Location $checkout
    try {
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        Invoke-Logged 'rollout.log' $python @('-m', 'pytest', '-q', '--basetemp', (Join-Path $fixture 'pytest'),
            '--junitxml', $report, 'tests/test_migrated_rollout_paths.py', 'tests/test_migrated_rollout_snapshot.py')
    } finally { Pop-Location }
    [xml]$xml = Get-Content -LiteralPath $report -Raw
    $cases = @($xml.SelectNodes('//testcase'))
    $skips = @($xml.SelectNodes('//testcase[skipped]') | ForEach-Object { $_.name })
    if ($cases.Count -ne 13 -or $skips.Count -ne 2 -or
        $skips -cnotcontains 'test_migrated_rollout[interrupted-paginated]' -or
        $skips -cnotcontains 'test_whole_import_failure_needs_manual_retry' -or
        $xml.SelectNodes('//testcase[failure or error]').Count) {
        throw 'Expected eleven passes and only the two POSIX fixture skips'
    }
}
