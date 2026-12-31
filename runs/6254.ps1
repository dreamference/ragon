# est_minutes=4 needs=none platform=windows scope=shared kit=none tools=cargo,tar
# Tracker #6254 on Windows: a copy that fails leaves a file it did not make, one that succeeds keeps the source's attributes
# and mark. The cases of a refused rename are for the other systems (runs/6254.sh).
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6254' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $checkout = Copy-RunSource @('ragon-rs/whole-write')
    $manifest = Join-Path $checkout 'ragon-rs/whole-write/Cargo.toml'
    $toml = [IO.File]::ReadAllText($manifest).Replace('tempfile = { workspace = true }', 'tempfile = "3"')
    [IO.File]::WriteAllText($manifest, "$toml`n[workspace]`n")
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    foreach ($name in 'a_failed_copy_leaves_a_file_it_did_not_create', 'a_new_copy_keeps_the_attributes_of_its_source',
        'a_copy_takes_the_mark_of_a_file_from_the_internet') {
        Invoke-Logged "$name.log" cargo.exe @('test', '-j', '4', '--manifest-path', $manifest, '--lib',
            "tests::$name", '--', '--exact')
        Assert-CargoPass "$name.log" "tests::$name"
    }
}
