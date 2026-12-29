# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none tools=pwsh
# covers: the node installer's checks all pass in Windows PowerShell 5.1, also the one that a watchdog that
# cannot be removed is named with the reason and the way.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4711' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    Invoke-Logged 'install-node.log' powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $source 'tests/windows/install-node.tests.ps1'))
}
