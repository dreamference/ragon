# est_minutes=3
# needs=none
$root = Split-Path -Parent $PSScriptRoot
$head = (git -C $root rev-parse HEAD)
$result = 'FAIL'
try {
    cargo test --locked --manifest-path (Join-Path $root 'ragon-rs/update-rollback/Cargo.toml') --test windows_rollback atomic_write_succeeds_when_record_json_is_briefly_held_open -- --exact
    if ($LASTEXITCODE -eq 0) { $result = 'PASS' }
} finally {
    Write-Output "RUN-RESULT issue=6091 result=$result platform=windows head=$head needs=none"
}
if ($result -eq 'PASS') { exit 0 }
exit 1
