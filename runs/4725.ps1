# Run script of #4725: a job of the node's service runs, and reads none of the service's keys.
# est_minutes=6 needs=none platform=windows kit=none scope=platform-specific
# Windows only; elevated, with cargo. The drill registers a service of its own and removes it.
$Repo = Split-Path -Parent $PSScriptRoot
$Head = (& git -C $Repo rev-parse HEAD 2>$null)
if (-not $Head) { $Head = "unknown" }
$Code = 0
# The supervisor builds alone, without the launcher's manifest above it, as in the workflow.
$Launcher = Join-Path $Repo "ragon-rs\Cargo.toml"
Rename-Item -LiteralPath $Launcher -NewName "Cargo.toml.aside" -ErrorAction Stop
Push-Location (Join-Path $Repo "ragon-rs\supervisor")
try {
    & cargo test --release --lib -- the_level_pipe_checks_the_connected_process the_level_pipe_answers_what_the_worker_started a_process_from_before_the_worker
    if ($LASTEXITCODE -ne 0) { $Code = 1 }
    & cargo test --release --test drills -- --exact --include-ignored --nocapture registered::a_job_of_the_service_reads_none_of_its_keys
    if ($LASTEXITCODE -ne 0) { $Code = 1 }
} finally {
    Pop-Location
    Rename-Item -LiteralPath "$Launcher.aside" -NewName "Cargo.toml"
}
$Result = if ($Code -eq 0) { "PASS" } else { "FAIL" }
Write-Output "RUN-RESULT issue=4725 result=$Result platform=windows head=$Head needs=none"
exit $Code
