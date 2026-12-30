# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar.exe
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '6244' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/delegate/Cargo.toml'
    $testName = 'copy::tests::npm_workspace_junction_points_into_the_copy'
    Invoke-Logged 'npm-junction.log' cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact')
    $testLog = Join-Path $evidence 'npm-junction.log'
    if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
        !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
        throw 'Expected exactly one passing regression'
    }
}
