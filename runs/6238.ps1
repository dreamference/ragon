# est_minutes=6 needs=none platform=windows scope=platform-specific kit=none tools=git.exe,cargo.exe,tar.exe,powershell.exe,lan-ipv6
# The Windows LAN certificate names only eligible local IPv6 addresses.
# The box needs an active IPv6 address; without it common.ps1 reports lan-ipv6 as missing and the run waits for another box.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6238' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    # The web crate builds alone; the workspace file names crates that only the Codex export has.
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $manifest = Join-Path $checkout 'ragon-rs/web/Cargo.toml'
    $case = 'cli::tests::windows_lan_ipv6_names_include_only_eligible_local_addresses'
    Invoke-Logged 'windows-web.log' cargo.exe @('test', '--manifest-path', $manifest, '--lib', '-j', '4', $case, '--', '--exact')
    Assert-CargoPass 'windows-web.log' $case
}
