# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none tools=cargo.exe,rustc.exe,tar.exe
# covers: a stopped voice is started by the service that started the web server.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6745' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # The web crate builds alone; the workspace file names crates that only the Codex export has.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/web/Cargo.toml'
    $case = 'a_stopped_voice_is_started_by_the_service_that_started_the_server'
    Invoke-Logged 'windows-web.log' cargo.exe @('test', '--manifest-path', $manifest, '--test', 'primary_only', '-j', '4', $case, '--', '--exact')
    Assert-CargoPass 'windows-web.log' $case
}
