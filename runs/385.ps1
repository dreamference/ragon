# est_minutes=10 needs=none platform=windows scope=platform-specific kit=none tools=python
# covers: the Windows half of #385. The real install.ps1, in Windows PowerShell 5.1, against a signed stand-in
# release: a saved "Add to my cluster" on an older node goes on once the new client is in place to say whether pairing
# is on. Then the switch turned off at each last question, with stand-ins for the service, the accounts and the request.
# No account, service or node is made; the user's PATH is changed and put back.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '385' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    foreach ($group in @('-SshConsentOnly', '-KindOnly', '-LateSshOnly')) {
        Invoke-Logged "windows$group.log" powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
            (Join-Path $source 'tests/windows/install-node.tests.ps1'), $group)
    }
    $log = 'refusals.log'
    Invoke-Logged $log powershell.exe @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $source 'tests/windows/install-refusals.tests.ps1'))
    if (!(Select-String -Quiet -SimpleMatch 'The same with pairing switched off' (Join-Path $evidence $log))) {
        throw 'The saved join was not run: this needs an x86_64 PC'
    }
}
