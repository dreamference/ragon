# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=python3.11,pytest,npm.cmd
# Tests with POSIX-only stand-ins do not run red on Windows.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6744' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('dreamference', 'scripts', 'tests', 'pyproject.toml', 'desktop/electron/linux', 'ide/vscode')
    Set-Location $checkout
    try {
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $env:PYTHONDONTWRITEBYTECODE = '1'
        Invoke-Logged 'pytest.log' $python @('-m', 'pytest', '-q', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'),
            'tests/test_admin_signal_error_paths.py::test_a_sudo_refusal_says_to_run_the_command_in_a_terminal',
            'tests/test_desktop.py::test_deb_postinst_configures_without_an_apparmor_directory',
            'tests/test_desktop.py::test_deb_postinst_writes_the_apparmor_profile_when_the_directory_exists',
            'tests/test_ragon_serve_launch_flags.py::test_strix_keeps_its_paged_command_byte_for_byte')
        Push-Location 'ide/vscode'
        try { Install-Js 'vscode-deps.log' } finally { Pop-Location }
        Invoke-RunPytest 'vsce' 1 @(
            'tests/test_ide_packaging_fixes.py::test_d5_vsce_packs_only_the_shipped_files')
    } finally { Set-Location $work }
}
