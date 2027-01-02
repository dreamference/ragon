# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd
# Run script for #4511: the editor tests that were red on native Windows pass there.
# Use an ordinary token: an account that may make symbolic links does not show the part of the fault that needs one.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '4511' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ide/vscode', 'desktop', 'ragon-rs/web/policy.json',
        'ragon-rs/web/vectors', 'contracts', 'dreamference')
    # Vitest's Unix socket fixtures need room below the 103-byte path limit.
    $socketTemp = (New-Item -ItemType Directory -Path (Join-Path $work "t$([guid]::NewGuid().ToString('N').Substring(0, 8))")).FullName
    $savedTemp = $env:TEMP
    $savedTmp = $env:TMP
    Set-Location (Join-Path $checkout 'ide/vscode')
    try {
        Install-Js 'npm.log'
        $env:TEMP = $env:TMP = $socketTemp
        $report = Join-Path $evidence 'files.json'
        Invoke-Logged 'files.log' npx.cmd @('vitest', 'run', 'src/ipc.test.ts', 'src/ide-link.test.ts',
            'src/context.test.ts', 'src/extension.test.ts', '--maxWorkers=2', '--reporter=default',
            '--reporter=json', "--outputFile.json=$report")
        $tests = @((Get-Content -LiteralPath $report -Raw -Encoding utf8 | ConvertFrom-Json).testResults |
            ForEach-Object { $_.assertionResults })
        # One test for each cause, by name: a skipped or a renamed one does not pass.
        foreach ($name in 'serves a request over a real socket', 'does not take over a live socket, and the first keeps serving',
            'reconciles symlinked and case-variant workspace roots and bounds Unix socket paths under SUN_LEN',
            'serves context when the editor opens an unresolved symlink root and the TUI asks by realpath',
            'canonicalPath, pathInside and collectContext reconcile symlinked and case-variant roots while blocking symlink escapes',
            'a move target, a linked name, a notebook tab and an unknown change are guarded too',
            'undo restores unopened and background files and reports distinct skips',
            'undo of a move with an edit needs Auto Save off before it touches the file; a plain move does not',
            'speaks JSONL over a real ChildProcess end-to-end and stops it on dispose') {
            if (@($tests | Where-Object { $_.title -ceq $name -and $_.status -ceq 'passed' }).Count -ne 1) {
                throw "Not passed: $name"
            }
            Write-Output "Passed: $name"
        }
    } finally {
        Set-Location $work
        $env:TEMP = $savedTemp
        $env:TMP = $savedTmp
        Remove-Item -LiteralPath $socketTemp -Recurse -Force
    }
}
