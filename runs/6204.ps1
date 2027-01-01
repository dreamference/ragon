# est_minutes=10 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar,icacls
# covers: Windows half of #6204. A linked config.toml keeps its access list, and the clean-up after a
# replacement that failed halfway loses no text; that failure itself is a probe run by hand. The runner must allow file symlinks.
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
            'kept::windows_tests::the_windows_replacement_keeps_the_old_file_as_the_backup',
            'kept::recovery_tests::a_file_saved_just_before_the_old_one_is_put_back_stays',
            'kept::recovery_tests::a_failed_write_of_the_new_file_puts_nothing_back',
            'kept::recovery_tests::a_backup_left_from_another_time_is_not_used_again',
            'settings::tests::a_file_that_cannot_be_read_is_not_written_over',
            'settings::tests::two_changes_at_once_are_both_kept',
            'tests::enabling_an_offered_skill_needs_no_lock',
            'tests::enabling_an_offered_skill_leaves_a_file_that_is_not_toml',
            'tests::enable_reports_catalogue_errors_without_writable_settings',
            'kept::recovery_tests::a_half_done_replacement_puts_the_old_file_back',
            'kept::recovery_tests::a_half_done_replacement_keeps_both_when_another_file_took_the_name',
            'kept::recovery_tests::a_replacement_that_moved_nothing_leaves_only_the_old_file')) {
        $log = ($name -replace '^.*::', '') + '.log'
        Invoke-Logged $log cargo.exe @('test', '--manifest-path', $manifest, '--lib', $name, '--', '--exact')
        Assert-CargoPass $log $name
    }
}
