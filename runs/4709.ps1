# est_minutes=8 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
# covers: Windows only, the sidecar test's missing program has a drive and folder. Unix accepts the old fixture too.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '4709' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs', 'contracts', 'dreamference')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/chat/Cargo.toml'
    $name = 'sidecar::radix_plus_tests::control_sidecar_refuses_other_actions_and_reports_a_missing_program'
    Invoke-Logged 'chat.log' cargo.exe @('test', '--manifest-path', $manifest, '--lib', $name, '--', '--exact')
    Assert-CargoPass 'chat.log' $name
}
