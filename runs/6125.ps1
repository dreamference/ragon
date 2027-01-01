# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar.exe
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '6125' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/delegate/Cargo.toml'
    $testName = 'exec::tests::killing_parent_runner_terminates_contained_child_tree'
    Invoke-Logged 'parent-death.log' cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact')
    $testLog = Join-Path $evidence 'parent-death.log'
    if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
        !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
        throw 'Expected exactly one passing regression'
    }
}
