# est_minutes=20 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,tar.exe
# The sync tests pass on Windows; the one that needs /bin/sh is not built there.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6736' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # These crates build alone; the workspace file names crates that only the Codex export has.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/sync/Cargo.toml'
    Invoke-Logged 'sync.log' cargo.exe @('test', '--manifest-path', $manifest, '-j', '4', '--test', 'sync', '--')
    if (!(Select-String -Quiet -Pattern '^test result: ok\. [1-9][0-9]* passed; 0 failed; 0 ignored;' -LiteralPath (Join-Path $evidence 'sync.log'))) {
        throw 'Expected every selected test to pass'
    }
    if (Select-String -Quiet -SimpleMatch 'a_held_conversation_is_archived_and_deleted_from_another_device ... ignored' -LiteralPath (Join-Path $evidence 'sync.log')) {
        throw 'The test is only marked as ignored'
    }
}
