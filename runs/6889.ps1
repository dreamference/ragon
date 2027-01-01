# est_minutes=6 needs=screen platform=windows scope=platform-specific tools=node,npm,python3.11
# covers: as 6889.sh, on Windows: the packaged app's first sign-in by password and by company, and a cold start after each.
# Tracker #6889. The person approves in the installed Edge; the app opens one page in this user's default browser.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6889' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=screen' {
    Open-RunProtocol
    Use-PackagedApp
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $checkout = Copy-RunSource @('desktop', 'dreamference', 'ragon-rs/web', 'scripts', 'tests')
    Invoke-Logged 'python.log' $python @('-m', 'venv', "$fixture/venv")
    $python = "$fixture/venv/Scripts/python.exe"
    Invoke-Logged 'python-deps.log' $python @('-m', 'pip', 'install', '--no-input', '--no-cache-dir',
        'requests', 'rich', 'argon2-cffi', 'cryptography')
    $env:PYTHONUTF8 = '1'
    $env:RAGON_GATE_CHANNEL = 'msedge'
    try {
        Set-Location -LiteralPath (Join-Path $checkout 'desktop/electron')
        Install-Js 'electron-deps.log'
        Set-Location -LiteralPath $checkout
        foreach ($row in @('desktop-password-windows', 'desktop-company-windows')) {
            Invoke-Logged "$row.log" $python @('scripts/desktop_first_signin_check.py', $row, '--app', $env:RAGON_GATE_APP)
        }
    } finally {
        Set-Location -LiteralPath $work
    }
}
