# est_minutes=10 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
# covers: Windows half of #6204. A linked config.toml keeps its access list, and a replacement that fails halfway
# loses neither the old text nor the new one. The links themselves are checked on Unix by 6204.sh.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6204' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs')
    # The crate builds outside the Codex workspace.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/skills/Cargo.toml'
    foreach ($name in @(
            'kept::windows_tests::a_linked_file_keeps_its_windows_access_list',
            'kept::windows_tests::a_name_taken_halfway_loses_no_text',
            'kept::recovery_tests::a_half_done_replacement_puts_the_old_file_back',
            'kept::recovery_tests::a_half_done_replacement_keeps_both_when_another_file_took_the_name',
            'kept::recovery_tests::a_replacement_that_moved_nothing_leaves_only_the_old_file')) {
        $log = ($name -replace '^.*::', '') + '.log'
        Invoke-Logged $log cargo.exe @('test', '--manifest-path', $manifest, '--lib', $name, '--', '--exact')
        Assert-CargoPass $log $name
    }
}
