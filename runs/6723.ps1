# est_minutes=5 needs=none platform=windows scope=platform-specific kit=none tools=cargo,tar
# Tracker #6723: a marked file is copied where the file system has no place for the mark.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6723' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/whole-write')
    $manifest = Join-Path $checkout 'ragon-rs/whole-write/Cargo.toml'
    $toml = [IO.File]::ReadAllText($manifest).Replace('tempfile = { workspace = true }', 'tempfile = "3"')
    [IO.File]::WriteAllText($manifest, "$toml`n[workspace]`n")
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $case = 'tests::a_copy_to_a_volume_without_streams_succeeds'
    Invoke-Logged 'test.log' cargo.exe @('test', '-j', '4', '--manifest-path', $manifest, '--lib',
        $case, '--', '--exact')
    Assert-CargoPass 'test.log' $case
}
