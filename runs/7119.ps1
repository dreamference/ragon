# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=python3.11
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '7119' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('tests', 'dreamference', 'pyproject.toml', 'setup.py', 'ragon-rs/tests/fixtures/node_key_lines.json')
    $bootstrap = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
    $venv = Join-Path $fixture 'venv'
    Invoke-Logged 'venv.log' $bootstrap @('-m', 'venv', $venv)
    $python = Join-Path $venv 'Scripts/python.exe'
    Invoke-Logged 'pip.log' $python @('-m', 'pip', 'install', 'pytest', 'requests', 'pyyaml', 'toml', 'rich', 'argon2-cffi', 'cryptography', 'numpy')
    $report = Join-Path $evidence 'signals.xml'
    $file = 'tests/test_advisor_serve_only.py'
    Push-Location $checkout
    try {
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        Invoke-Logged 'signals.log' $python @('-m', 'pytest', '-q', '--basetemp', (Join-Path $fixture 'pytest'),
            '--junitxml', $report, "$file`::test_a_setup_that_a_signal_cuts_off_is_undone",
            "$file`::test_a_signal_does_not_cut_the_undo_off", "$file`::test_a_setup_puts_the_signal_handlers_back",
            "$file`::test_a_setup_under_nohup_goes_on")
    } finally { Pop-Location }
    [xml]$xml = Get-Content -LiteralPath $report -Raw
    $cases = @($xml.SelectNodes('//testcase'))
    $skips = @($xml.SelectNodes('//testcase[skipped]'))
    $passed = @($xml.SelectNodes('//testcase[not(skipped or failure or error)]'))
    if ($cases.Count -ne 7 -or $skips.Count -ne 6 -or $passed.Count -ne 1 -or
        $passed[0].name -cne 'test_a_setup_puts_the_signal_handlers_back[SIGTERM]' -or
        @($skips | Where-Object { $_.skipped.message -cnotmatch 'POSIX|Windows has no SIGHUP' }).Count) {
        throw 'Expected SIGTERM handler restoration to pass and only the six POSIX cases to skip'
    }
}
