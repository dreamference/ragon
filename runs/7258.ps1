# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=python3.11
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '7258' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('tests', 'dreamference', 'pyproject.toml', 'setup.py')
    $bootstrap = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
    $venv = Join-Path $fixture 'venv'
    Invoke-Logged 'venv.log' $bootstrap @('-m', 'venv', $venv)
    $python = Join-Path $venv 'Scripts/python.exe'
    Invoke-Logged 'pip.log' $python @('-m', 'pip', 'install', 'pytest', 'requests', 'pyyaml',
        'toml', 'rich', 'argon2-cffi', 'cryptography', 'numpy', 'tzlocal')

    $report = Join-Path $evidence 'pytest.xml'
    Push-Location $checkout
    try {
        Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '--basetemp',
            (Join-Path $fixture 'pytest'), '--junitxml', $report, 'tests/test_forge_restore.py')
    } finally { Pop-Location }

    $expectedSkips = @{
        test_interrupted_swap_finishes_move = 6
        test_interrupted_restore_finishes_role_and_config = 4
        test_interrupted_swap_restores_former_directory = 2
        test_a_swap_that_cannot_be_settled_keeps_the_forge_stopped = 1
        test_a_second_restore_first_settles_the_one_that_was_broken_off = 1
        test_interrupted_rollback_puts_former_data_back_before_start = 2
        test_a_rollback_that_cannot_write_and_is_cut_off_is_finished = 4
        test_a_rollback_cut_off_among_the_settings_is_finished = 2
    }
    [xml]$xml = Get-Content -LiteralPath $report -Raw
    foreach ($case in $xml.SelectNodes('//testcase[skipped]')) {
        $name = ($case.name -split '\[', 2)[0]
        if ($case.skipped.type -cne 'pytest.skip' -or
            $case.skipped.message -cne 'Crash recovery fixture requires os.fork (bug #7258)' -or
            -not $expectedSkips.ContainsKey($name) -or $expectedSkips[$name] -le 0) {
            throw "Unexpected skipped case $($case.name)"
        }
        $expectedSkips[$name]--
    }
    if (@($expectedSkips.Values | Where-Object { $_ -ne 0 }).Count -or
        -not $xml.SelectNodes('//testcase[not(skipped or failure or error)]').Count) {
        throw 'Expected every fork case to skip and the remaining restore cases to pass'
    }
}
