# est_minutes=6 needs=none platform=windows scope=shared kit=none tools=cargo,tar.exe
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '6394' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/automations-sched/Cargo.toml'
    $testName = 'resume_excludes_occurrence_between_last_paused_tick_and_resume'
    Invoke-Logged 'scheduler.log' cargo @('test', '--manifest-path', $manifest, '--test', 'scheduler', $testName, '--', '--exact')
    $testLog = Join-Path $evidence 'scheduler.log'
    if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
        !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
        throw 'Expected exactly one passing regression'
    }
}
