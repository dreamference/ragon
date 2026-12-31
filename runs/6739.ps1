# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# The release plan's digest is the same in a CRLF checkout; the bash cases are skipped.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6739' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', '.github')
    Set-Location $checkout
    try {
        Invoke-RunPytest 'pytest' 1 @(
            'tests/test_release_promotion.py::test_release_cannot_build')
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $env:PYTHONDONTWRITEBYTECODE = '1'
        Invoke-Logged 'whole.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'),
            'tests/test_release_promotion.py')
    } finally { Set-Location $work }
}
