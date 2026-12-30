# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,git
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5241' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop/electron', 'desktop/shared', 'desktop/ui/src', 'ragon-rs')
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        $selection = 'do not follow a symbolic link to a repository outside the worktree'
        Invoke-Logged 'worktree.log' npm.cmd @('test', '--', 'src/worktree.test.ts', '-t', $selection,
            '--reporter=json', "--outputFile=$(Join-Path $evidence 'worktree.json')")
        Assert-TestCount 'worktree.json' 1 -Selection $selection
    } finally { Pop-Location }
}
