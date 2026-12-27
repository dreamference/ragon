# est_minutes=10 needs=screen,two-nodes platform=windows scope=platform-specific
# covers: Packaged notice using an installed Windows node by direct address with discovery unavailable.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '899' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=screen,two-nodes' {
    if (!$env:RAGON_RUN_UPDATE_NODE -or !$env:RAGON_RUN_UPDATED_APP -or
        !(Test-Path -LiteralPath $env:RAGON_RUN_UPDATED_APP -PathType Leaf)) {
        throw 'The isolated direct node and updated package are required'
    }
    Open-RunProtocol
    Use-PackagedApp
    $checkout = Copy-RunSource @('desktop/electron', 'runs/899.e2e.ts')
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        Copy-Item ../../runs/899.e2e.ts e2e/issue-899.e2e.ts
        Invoke-PackagedSpec 'issue-899\.e2e\.ts$' 'notice.json' 1
    } finally {
        Pop-Location
    }
}
