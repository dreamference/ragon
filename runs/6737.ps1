# est_minutes=20 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,tar.exe
# The two overlay record tests compare the path as Windows writes it.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6737' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # These crates build alone; the workspace file names crates that only the Codex export has.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/web/Cargo.toml'
    Invoke-Logged 'web.log' cargo.exe @('test', '--manifest-path', $manifest, '-j', '4', '--lib', 'cli::tests::an_overlay_', '--', '--include-ignored')
    if (!(Select-String -Quiet -Pattern '^test result: ok\. 2 passed; 0 failed; 0 ignored;' -LiteralPath (Join-Path $evidence 'web.log'))) {
        throw 'Expected every selected test to pass'
    }
}
