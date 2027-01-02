# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,ssh-keygen
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '7292' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('--exclude=tests/fixtures/fit', 'tests', 'dreamference', 'contracts', 'install.sh', 'install.ps1', 'pyproject.toml', 'setup.py')
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
    $venv = Join-Path $fixture 'venv'
    Invoke-Logged 'venv.log' $python @('-m', 'venv', $venv)
    $python = Join-Path $venv 'Scripts/python.exe'
    Invoke-Logged 'pip.log' $python @('-m', 'pip', 'install', 'pytest', 'requests', 'pyyaml',
        'toml', 'rich', 'argon2-cffi', 'cryptography', 'numpy', 'tzlocal')
    $report = Join-Path $evidence 'pytest.xml'
    Push-Location $checkout
    try {
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '--basetemp', (Join-Path $fixture 'pytest'),
            '--junitxml', $report, 'tests/test_install_ps1_signature.py::test_powershell_names_only_a_verified_public_release')
    } finally { Pop-Location }
    [xml]$results = Get-Content -LiteralPath $report -Raw
    if ($results.SelectNodes('//testcase').Count -ne 5 -or
        $results.SelectNodes('//testcase[error or failure or skipped]').Count -ne 0) {
        throw 'All five PowerShell release cases must pass'
    }
}
