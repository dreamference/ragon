# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar.exe
. "$PSScriptRoot/common.ps1"
Invoke-IssueRun '6125' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/delegate/Cargo.toml'
    foreach ($testName in @('contain::tests::a_command_outside_its_job_ends_with_its_runner',
            'exec::tests::killing_parent_runner_terminates_contained_child_tree',
            'exec::tests::killing_parent_runner_terminates_a_grandchild_whose_parent_has_ended')) {
        $log = ($testName -split '::')[-1] + '.log'
        Invoke-Logged $log cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact')
        $testLog = Join-Path $evidence $log
        if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
            !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
            throw "Expected $testName to pass"
        }
    }
}
