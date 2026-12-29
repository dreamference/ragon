# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none
# covers: a quoted project task runs in the real cmd.exe, and the command line the holder gives it. The packaged app is separate.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4546' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web', 'ragon-rs/tests/fixtures', 'ragon-rs/vectors')
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        $report = Join-Path $evidence 'tasks.json'
        Invoke-Logged 'tasks.log' npm.cmd @('test', '--', 'src/platform.test.ts', 'src/tasks.test.ts', '-t', '#4546',
            '--reporter=json', "--outputFile=$report")
        Assert-TestCount 'tasks.json' 2 -Selection '#4546'
    } finally { Pop-Location }
}
