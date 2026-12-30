# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5799' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/log', 'ragon-rs/vectors')
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $manifest = Join-Path $checkout 'ragon-rs/log/Cargo.toml'
    foreach ($name in @(
            'windows_rotation_reopens_peer_handle',
            'windows_rotation_blocked_rename_keeps_writing')) {
        $log = "$name.log"
        Invoke-Logged $log cargo.exe @('test', '--manifest-path', $manifest, '--test', 'behaviour', $name, '--', '--exact')
        Assert-CargoPass $log $name
    }
}
