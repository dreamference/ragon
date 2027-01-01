# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,tar.exe,pytest
# Tracker #6601: a handle on the live log, there before the rotation or coming during it, neither has the previous
# log compressed for nothing nor the rotation tried at every line, in the Rust writer and in the Python one. A copy
# that such a rotation leaves behind is no generation, and any other refusal is an error. An archive that was not
# put in place after the live log was renamed is kept, also when the next log begins with the same bytes.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6601' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/log', 'ragon-rs/vectors', 'dreamference', 'scripts', 'tests', 'pyproject.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/log/Cargo.toml'
    foreach ($case in 'windows_rotation_blocked_rename_does_not_recompress_previous_log',
        'windows_rotation_blocked_rename_keeps_writing',
        'windows_rotation_keeps_out_a_reader_that_comes_during_compression',
        'a_pending_copy_of_the_previous_log_is_not_a_generation',
        'a_pending_generation_is_kept_when_the_next_one_begins_with_its_bytes',
        'a_pending_archive_that_was_never_finished_does_not_evict_a_generation',
        'a_pending_archive_beside_an_unreadable_previous_log_stays') {
        Invoke-Logged "$case.log" cargo.exe @('test', '--manifest-path', $manifest, '--test', 'behaviour', '-j', '4', $case, '--', '--exact')
        Assert-CargoPass "$case.log" $case
    }
    $case = 'sink::tests::only_a_refusal_of_windows_is_a_delay'
    Invoke-Logged 'refusal.log' cargo.exe @('test', '--manifest-path', $manifest, '--lib', '-j', '4', $case, '--', '--exact')
    Assert-CargoPass 'refusal.log' $case
    Push-Location -LiteralPath $checkout
    try {
        Invoke-RunPytest 'pytest' 15 @('tests/test_logging_writer.py', '-k',
            'tried_once_a_second or compressed_for_nothing or error_and_not_a_delay or stays_behind or a_pending_')
    } finally {
        Pop-Location
    }
}
