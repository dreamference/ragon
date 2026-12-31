# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,git,tar
# covers: #6466. A Hand off that Git cannot finish leaves both checkouts right; Archive and Delete remove only the leaving chat's worktree.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6466' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web/policy.json', 'ragon-rs/web/admin-rest.json')
    foreach ($part in @(
            @{ Folder = 'electron'; Passed = 18; Files = @('src/worktree.test.ts', 'src/main-router.test.ts') },
            @{ Folder = 'ui'; Passed = 2; Files = @('src/appWorktrees.test.tsx') })) {
        Push-Location (Join-Path $checkout "desktop/$($part.Folder)")
        try {
            Install-Js "$($part.Folder)-deps.log"
            $report = "$($part.Folder).json"
            Invoke-Logged "$($part.Folder).log" npm.cmd (@('test', '--') + $part.Files + @('-t', '#6466', '--maxWorkers=2',
                '--reporter=json', "--outputFile=$(Join-Path $evidence $report)"))
            Assert-TestCount $report $part.Passed -Selection '#6466'
        } finally {
            Pop-Location
        }
    }
}
