# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar.exe
# On Unix the inode already tells the two files apart: a pass there proves nothing.
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '6018' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/monitor/Cargo.toml'
    $testName = 'agents::tests::a_same_length_replacement_is_read_from_the_start'
    Invoke-Logged 'monitor.log' cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact')
    $testLog = Join-Path $evidence 'monitor.log'
    if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
        !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
        throw 'Expected exactly one passing regression'
    }
}
