# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd
# covers: the .cmd compose test removes its folder although another program still holds it briefly.
# Margins: the holder lets go about 7 s after the pid file appears; the removal starts about 5 s after
# the start and is tried again for about 5.5 s. The unfixed test meets the held folder and fails.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6539' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop/electron', 'desktop/shared', 'desktop/ui/src', 'ragon-rs')
    Set-Location (Join-Path $checkout 'desktop/electron')
    $mark = Join-Path $evidence 'held'
    Remove-Item -LiteralPath $mark -ErrorAction SilentlyContinue
    $holder = $null
    try {
        Install-Js 'npm.log'
        $holder = Start-Job -ArgumentList $fixture, $mark -ScriptBlock {
            param($Folder, $Mark)
            $until = (Get-Date).AddMinutes(4)
            while ((Get-Date) -lt $until) {
                $found = Get-ChildItem -Path (Join-Path $Folder 'ragon-compose-*\pid') -ErrorAction SilentlyContinue |
                    Select-Object -First 1
                if ($found) {
                    Start-Process cmd.exe -ArgumentList '/d /c ping -n 8 127.0.0.1 >nul' -WorkingDirectory $found.DirectoryName -WindowStyle Hidden
                    Set-Content -Path $Mark -Value 'held'
                    break
                }
                Start-Sleep -Milliseconds 50
            }
        }
        $name = 'composing a prompt leaves no program behind a .cmd'
        Invoke-Logged 'vitest.log' npx.cmd @('vitest', 'run', '--project', 'app', 'src/server.test.ts', '-t', $name,
            '--reporter=json', "--outputFile=$(Join-Path $evidence 'vitest.json')")
        Assert-TestCount 'vitest.json' 1 -Selection ([regex]::Escape($name))
        if (-not (Test-Path -LiteralPath $mark)) { throw 'The folder was never held, so the run shows nothing' }
    } finally {
        if ($holder) { Stop-Job $holder; Remove-Job $holder -Force }
        Set-Location $work
    }
}
