# Run script of #5727: Windows pipe shutdown accounting of the telemetry store.
# est_minutes=8 needs=none platform=windows kit=none scope=platform-specific tools=cargo
# Windows only, with cargo; it works on a copy of the crates under TEMP.
$Repo = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
$Head = if ($env:RUN_HEAD) { $env:RUN_HEAD } else { (& git -C $Repo rev-parse HEAD 2>$null) }
if (-not $Head) { $Head = "unknown" }
$Result = "FAIL"
$Work = Join-Path ([IO.Path]::GetTempPath()) ("r5727-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
$OldTarget = $env:CARGO_TARGET_DIR

function Test-One([string[]]$Target, [string]$Name) {
    & cargo test @Target $Name -- --exact | Tee-Object -Variable Lines | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "cargo test $Name ended with $LASTEXITCODE" }
    if (-not ($Lines | Where-Object { "$_" -like "*test result: ok. 1 passed; 0 failed*" })) {
        throw "$Name did not run exactly once"
    }
}

try {
    New-Item -ItemType Directory -Path $Work -ErrorAction Stop | Out-Null
    Copy-Item -LiteralPath (Join-Path $Repo "ragon-rs") -Destination $Work -Recurse -ErrorAction Stop
    # The crate stands alone: without the workspace file it needs no Codex sources.
    Remove-Item (Join-Path $Work "ragon-rs\Cargo.toml") -ErrorAction Stop
    if (-not $OldTarget) { $env:CARGO_TARGET_DIR = Join-Path $Work "target" }
    Push-Location (Join-Path $Work "ragon-rs\telemetry-store") -ErrorAction Stop
    try {
        Test-One @("--lib") "receiver::stop_drains_writes_before_the_pipe_completion_is_dispatched"
        foreach ($Pass in 1..20) {
            Write-Output "Flood run $Pass of 20"
            Test-One @("--test", "producer") "a_flood_of_one_component_costs_the_others_nothing"
        }
        $Result = "PASS"
    } finally { Pop-Location }
} catch {
    Write-Output "$_"
} finally {
    $env:CARGO_TARGET_DIR = $OldTarget
    Remove-Item $Work -Recurse -Force -ErrorAction SilentlyContinue
}
Write-Output "RUN-RESULT issue=5727 result=$Result platform=windows head=$Head needs=none"
if ($Result -ne "PASS") { exit 1 }
exit 0
