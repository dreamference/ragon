# est_minutes=4 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,tar.exe,pytest
# Tracker #6601: a handle on the live log, there before the rotation or coming during it, neither has the previous
# log compressed for nothing nor the rotation tried at every line, in the Rust writer and in the Python one.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6601' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/log', 'ragon-rs/vectors', 'dreamference', 'scripts', 'tests', 'pyproject.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/log/Cargo.toml'
    foreach ($case in 'windows_rotation_blocked_rename_does_not_recompress_previous_log',
        'windows_rotation_blocked_rename_keeps_writing',
        'windows_rotation_keeps_out_a_reader_that_comes_during_compression') {
        Invoke-Logged "$case.log" cargo.exe @('test', '--manifest-path', $manifest, '--test', 'behaviour', '-j', '4', $case, '--', '--exact')
        Assert-CargoPass "$case.log" $case
    }
    Push-Location -LiteralPath $checkout
    try {
        Invoke-RunPytest 'pytest' 3 @('tests/test_logging_writer.py', '-k', 'tried_once_a_second or compressed_for_nothing')
    } finally {
        Pop-Location
    }
}
