# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd
# covers: Windows VS Code title bar binds its offered answer to the waiting request in the active editor group. Mac is separate.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '3965' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ide/vscode', 'desktop', 'ragon-rs/web', 'ragon-rs/tests/fixtures', 'ragon-rs/vectors')
    $editorZip = Join-Path $fixture 'editor.zip'
    Invoke-WebRequest -TimeoutSec 180 -Uri 'https://update.code.visualstudio.com/1.110.0/win32-x64-archive/stable' -OutFile $editorZip
    $editorSha = 'cadcb34fdf271fc65ebeecf630badb62379b42abe7752f5fb240f1355e33bde0'
    if ((Get-FileHash -LiteralPath $editorZip -Algorithm SHA256).Hash -ine $editorSha) {
        throw 'VS Code 1.110.0 Windows archive checksum does not match'
    }
    $editorDir = Join-Path $fixture 'editor'
    Expand-Archive -LiteralPath $editorZip -DestinationPath $editorDir
    $editor = Join-Path $editorDir 'Code.exe'
    if (!(Test-Path -LiteralPath $editor -PathType Leaf)) { throw 'The downloaded VS Code archive has no Code.exe' }

    Push-Location (Join-Path $checkout 'desktop/ui')
    try { Install-Js 'ui-deps.log' } finally { Pop-Location }

    Push-Location (Join-Path $checkout 'ide/vscode')
    try {
        Install-Js 'editor-deps.log'
        # Substitute only the test agent wrapper. Keep the editor and its assertions unchanged.
        $runner = Join-Path (Get-Location).Path 'test/ide-link/run-diffs.cjs'
        $text = [IO.File]::ReadAllText($runner)
        $unixWrapper = '(?m)^  const agent = path\.join\(root, "ragon"\);\r?\n  fs\.writeFileSync\(agent, .*?\);\r?$'
        $windowsWrapper = @'
  const agent = path.join(root, "ragon.cmd");
  fs.writeFileSync(agent, `@echo off\r\n"${process.execPath}" "${path.join(__dirname, "stand-in-agent.cjs")}" %*\r\n`);
'@
        if ([regex]::Matches($text, $unixWrapper).Count -ne 1) { throw 'The VS Code fixture wrapper has changed' }
        [IO.File]::WriteAllText($runner, [regex]::Replace($text, $unixWrapper, { param($match) $windowsWrapper }))

        Invoke-Logged 'editor-build.log' npm.cmd @('run', 'build')
        Invoke-Logged 'title-bar.log' node.exe @('test/ide-link/run-diffs.cjs', $editor)
        if (!(Select-String -Quiet -SimpleMatch "the diffs' title bar passed in VS Code" (Join-Path $evidence 'title-bar.log'))) {
            throw 'The real editor did not complete the title-bar suite'
        }

        $report = Join-Path $evidence 'approvals.json'
        $selection = "title bar's Accept follows|the change of a request the title bar cannot answer"
        Invoke-Logged 'approvals.log' npm.cmd @('test', '--', 'src/extension.test.ts', '-t', $selection,
            '--reporter=json', "--outputFile=$report")
        Assert-TestCount 'approvals.json' 2 -Selection $selection

        # Repeat the real editor check with the same two gates removed as in the Mac proof.
        $approvals = Join-Path (Get-Location).Path 'src/approvals.ts'
        $text = [IO.File]::ReadAllText($approvals)
        $controls = [ordered]@{
            'offered: offeredFileAnswers(params.availableDecisions)' = 'offered: offeredFileAnswers(undefined)'
            'const shown = documents.shown(uri);' = 'void uri; const shown = documents.shown();'
        }
        foreach ($fixed in $controls.Keys) {
            if ([regex]::Matches($text, [regex]::Escape($fixed)).Count -ne 1) {
                throw "Cannot construct the title-bar control for $fixed"
            }
            $text = $text.Replace($fixed, $controls[$fixed])
        }
        [IO.File]::WriteAllText($approvals, $text)
        Invoke-Logged 'editor-build-red.log' npm.cmd @('run', 'build')
        $red = Join-Path $evidence 'title-bar-red.log'
        & node.exe 'test/ide-link/run-diffs.cjs' $editor 2>&1 | ForEach-Object { "$_" } | Set-Content -Encoding utf8 -LiteralPath $red
        $expected = 'two diffs of several files, the right one active: expected|a diff of several files, and one of a single file, which is active: expected|the button above the left diff answers the left request|a press that could be for either diff answers nothing'
        if ($LASTEXITCODE -ne 1 -or !(Select-String -Quiet -Pattern $expected -LiteralPath $red)) {
            throw 'The real editor did not reject the title-bar control for the expected reason'
        }
    } finally {
        Pop-Location
    }
}
