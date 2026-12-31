# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=cargo,rustc,git,tar
# covers: #6807. A restore of the Windows forge that is cut off, or whose rename fails, while it swaps the data
# folder: the next start finishes the move or puts the former folder back, and a failed rename puts it back at once.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6807' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('forge/windows/ragon-forge', 'ragon-rs/safegit')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'forge/windows/ragon-forge/Cargo.toml'
    foreach ($name in @(
            'an_interrupted_swap_is_finished_at_the_next_start',
            'an_interrupted_swap_whose_new_data_is_gone_puts_the_former_folder_back',
            'a_failed_rename_puts_the_former_folder_back_at_once',
            'a_swap_that_cannot_be_settled_keeps_the_forge_stopped',
            'a_restore_cut_off_after_the_swap_gets_its_secrets_and_hooks_at_the_next_start',
            'a_second_restore_first_settles_the_one_that_was_broken_off')) {
        Invoke-Logged "$name.log" cargo.exe @('test', '--release', '--locked', '--manifest-path', $manifest, '--lib',
            "backup::tests::$name", '--', '--exact')
        Assert-CargoPass "$name.log" "backup::tests::$name"
    }
    # The restore of a whole set, as the command does it.
    $name = 'restore_set_brings_back_the_data_of_a_backup_and_keeps_the_damaged_folder'
    Invoke-Logged "$name.log" cargo.exe @('test', '--release', '--locked', '--manifest-path', $manifest,
        '--test', 'backup_cli', $name, '--', '--exact')
    Assert-CargoPass "$name.log" $name
}
