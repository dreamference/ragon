# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest
# The systemd timer migration's tests do not run red on Windows.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6743' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml')
    Set-Location $checkout
    try {
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $env:PYTHONDONTWRITEBYTECODE = '1'
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'),
            'tests/test_night_shift_migrate.py::test_an_enabled_service_with_a_live_lock_is_ready',
            'tests/test_night_shift_migrate.py::test_foreground_scheduler_alone_preserves_legacy_timer',
            'tests/test_night_shift_migrate.py::test_legacy_enable_preserves_its_saved_window')
    } finally { Set-Location $work }
}
