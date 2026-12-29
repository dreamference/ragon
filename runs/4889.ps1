# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=pwsh,python,ssh-keygen
# covers: install.ps1 checks the signature of a SHA256SUMS it holds open, in Windows PowerShell 5.1 and in
# PowerShell 7: the signed release installs; a changed, wrongly signed or unsigned one does not.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4889' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    foreach ($shell in 'powershell', 'pwsh') {
        Invoke-Logged "test-signature-$shell.log" "$shell.exe" @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
            (Join-Path $source 'tests/windows/test-signature.tests.ps1'))
    }
    Invoke-Logged 'install-signature.log' powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $source 'tests/windows/install-signature.tests.ps1'))
}
