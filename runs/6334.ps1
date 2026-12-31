# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=git.exe,cargo.exe,tar.exe,powershell.exe,non-utc-timezone
# The Windows spending day follows the local time of the node.
# The box needs a time zone other than UTC; without it common.ps1 reports non-utc-timezone as missing and the run waits for another box.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6334' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # The web crate builds alone; the workspace file names crates that only the Codex export has.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/web/Cargo.toml'
    $case = 'repo_limits::tests::windows_budget_uses_node_local_time'
    Invoke-Logged 'windows-web.log' cargo.exe @('test', '--manifest-path', $manifest, '--lib', '-j', '4', $case, '--', '--exact')
    Assert-CargoPass 'windows-web.log' $case
}
