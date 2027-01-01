# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=npm.cmd,tar
# covers: #6913. Twelve windows of the desktop app end while their app server starts programs without a pause: none that
# was only half made stays, and every one that had got going does. And a window's end is told in time while a program
# that stays has the app server's outputs open. The app server is a stand-in. And the app quits only once every server
# it stopped has ended, also one before the last (with stand-ins for Electron and the holders).
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6913' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('desktop', 'ragon-rs', 'contracts', 'release')
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'install.log'
        Invoke-Logged 'window-end.log' npm.cmd @('test', '--', 'src/window-end.test.ts', '--reporter=json',
            "--outputFile=$(Join-Path $evidence 'window-end.json')")
        Assert-TestCount 'window-end.json' 2
        Invoke-Logged 'main-quit.log' npm.cmd @('test', '--', 'src/main-quit.test.ts', '-t', '#6913', '--reporter=json',
            "--outputFile=$(Join-Path $evidence 'main-quit.json')")
        Assert-TestCount 'main-quit.json' 3 -Selection '#6913'
    } finally {
        Pop-Location
    }
}
