# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none
# covers: Windows half of #376. The installer's SSH consent functions run against temporary files and a recording
# stand-in for the service and the accounts, unattended, and no system setting changes. A real decline, accept or
# undo is not shown: those need a person at an elevated local console.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '376' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $log = 'ssh-consent.log'
    Invoke-Logged $log powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $source 'tests/windows/install-node.tests.ps1'), '-SshConsentOnly')
    if (!(Select-String -Quiet '^All [1-9][0-9]* SSH consent checks passed\.$' (Join-Path $evidence $log))) {
        throw 'The SSH consent checks did not complete'
    }
}
