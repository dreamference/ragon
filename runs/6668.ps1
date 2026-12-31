# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,tar.exe
# Tracker #6668: ragon-log names every windows-sys feature it uses, so it compiles and rotates on Windows on its own.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6668' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/log', 'ragon-rs/vectors')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/log/Cargo.toml'
    # The library alone first: its tests' crates must not be what turns a feature on.
    Invoke-Logged 'check-lib.log' cargo.exe @('check', '--manifest-path', $manifest, '-j', '4', '--lib')
    Invoke-Logged 'check-all.log' cargo.exe @('check', '--manifest-path', $manifest, '-j', '4', '--all-targets')
    $case = 'windows_rotation_blocked_rename_keeps_writing'
    Invoke-Logged 'behaviour.log' cargo.exe @('test', '--manifest-path', $manifest, '--test', 'behaviour', '-j', '4', $case, '--', '--exact')
    Assert-CargoPass 'behaviour.log' $case
}
