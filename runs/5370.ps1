# est_minutes=12 needs=none platform=windows scope=platform-specific kit=none tools=powershell,pwsh,python,ssh-keygen,pytest
# covers: install.ps1 checks a SHA256SUMS well over 8192 bytes by its signed digest, in Windows PowerShell 5.1 and in
# PowerShell 7: the list passes, the same list changed at its end does not, an older release without the digest is
# checked or refused but never waited for, and a signed release installs.
# A stand-in hangs on a signed file over 8192 bytes: the OpenSSH_9.5p2 of Windows 10.0.26300 does not. With the
# install.ps1 from before the fix (b1bb46c5b5) this run fails after 120 seconds in each PowerShell, whatever the version.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5370' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $env:PYTHONDONTWRITEBYTECODE = '1'
    # --runxfail: where the tests are still marked as an open bug, their failure is this run's failure.
    Push-Location $source
    try {
        Invoke-Logged 'signature.log' $python @('-m', 'pytest', '-q', '--runxfail', '-p', 'no:cacheprovider',
            '--basetemp', (Join-Path $fixture 'pytest'), 'tests/test_install_ps1_signature.py')
    } finally { Pop-Location }
    # One for each PowerShell: a skipped one is no pass.
    if (-not (Select-String -LiteralPath (Join-Path $evidence 'signature.log') -Pattern '\b2 passed\b' -Quiet)) {
        throw 'The signature check did not run in both PowerShells'
    }
    Invoke-Logged 'install-signature.log' powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $source 'tests/windows/install-signature.tests.ps1'), '-Python', $python)
}
