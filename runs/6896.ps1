# est_minutes=10 needs=none platform=windows scope=platform-specific tools=npm.cmd
# covers: packaged Windows Deny, Approve and Read only against the kit's ragon and a scripted model.
# The release job leaves these three cases out until this script has passed on Windows.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6896' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    Open-RunProtocol
    $checkout = Copy-RunSource @('desktop', 'ragon-rs/web')
    Use-PackagedApp
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        Invoke-PackagedSpec 'real-gate-approval\.e2e\.ts$' 'approvals.json' 3
    } finally {
        Pop-Location
    }
}
