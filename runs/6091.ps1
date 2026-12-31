# est_minutes=3 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe
# Windows atomic record replacement retries transient sharing or access-denied holds.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6091' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/update-rollback', 'ragon-rs/watchdog/src')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/update-rollback/Cargo.toml'
    $case = 'atomic_write_succeeds_when_record_json_is_briefly_held_open'
    Invoke-Logged 'windows-rollback.log' cargo.exe @('test', '--locked', '--manifest-path', $manifest,
        '--test', 'windows_rollback', $case, '--', '--exact')
    Assert-CargoPass 'windows-rollback.log' $case
}
