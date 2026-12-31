# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none tools=cargo,git,tar
# covers: #5484. On NTFS, Undo leaves a surplus folder or link whose named streams it does not store, names it, undoes
# the rest, and refuses before any change when another entry has to take its place.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5484' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/desk', 'ragon-rs/airgapped', 'ragon-rs/safegit')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/desk/Cargo.toml'
    foreach ($name in @(
            'undo_does_not_destroy_the_stream_of_a_folder_it_cannot_keep',
            'a_folder_or_link_left_for_its_streams_is_named_and_the_rest_is_undone',
            'a_folder_with_streams_where_a_document_was_stops_the_undo_before_any_change')) {
        Invoke-Logged "$name.log" cargo.exe @('test', '--manifest-path', $manifest, '--lib',
            "undo::windows_tests::$name", '--', '--exact')
        Assert-CargoPass "$name.log" "undo::windows_tests::$name"
    }
}
