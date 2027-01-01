# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,git,tar
# covers: #6463. An interrupted or finished Hand off keeps the chat with its files, and the old worktree goes only after a click. A new chat's worktree is not lost when its start is cut off.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6463' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web/policy.json', 'ragon-rs/web/admin-rest.json')
    # One case is about a hook that Git runs with sh; the test skips it on Windows.
    $selection = '#6463(?!: the start is on disk before)'
    foreach ($part in @(
            @{ Folder = 'electron'; Passed = 17; Files = @('src/worktree.test.ts', 'src/worktree-start.test.ts', 'src/main-router.test.ts') },
            @{ Folder = 'ui'; Passed = 9; Files = @('src/appWorktreeHandoff.test.tsx', 'src/appWorktreeStart.test.tsx') })) {
        Push-Location (Join-Path $checkout "desktop/$($part.Folder)")
        try {
            Install-Js "$($part.Folder)-deps.log"
            $report = "$($part.Folder).json"
            Invoke-Logged "$($part.Folder).log" npm.cmd (@('test', '--') + $part.Files + @('-t', $selection, '--maxWorkers=2',
                '--reporter=json', "--outputFile=$(Join-Path $evidence $report)"))
            Assert-TestCount $report $part.Passed -Selection $selection
        } finally {
            Pop-Location
        }
    }
}
