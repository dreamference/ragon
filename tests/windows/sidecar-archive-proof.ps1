# The Windows node's sidecar archive, taken as a node takes it (.github/workflows/windows-sidecars.yml).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\sidecar-archive-proof.ps1 -Archive <zip> -Tools <folder>
#
# <folder> holds ragon-node-package.exe, ragon-supervisor.exe and ragon-standin-engine.exe. The archive
# is checked, staged and its models put in place by the code that install.ps1 and `ragon update` run.
# The supervisor then starts the archive's own descriptors beside a stand-in engine, and `health` waits
# for all of them as the installer does. Last, each is asked for what it does: its search
# settings, a transcript, an image's vector, a repository. Prints PASS or FAIL per step; the exit code
# is the number of failures.
param(
    [Parameter(Mandatory = $true)][string]$Archive,
    [Parameter(Mandatory = $true)][string]$Tools,
    [string]$Work = (Join-Path ([IO.Path]::GetTempPath()) "ragon-sidecar-proof")
)
$ErrorActionPreference = "Stop"
$Failures = 0
# Windows PowerShell 5.1 makes a native program's stderr an error, fatal under "Stop": judge by exit code.
function Step([string]$Name, [scriptblock]$Body) {
    $Saved = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $global:LASTEXITCODE = 0
    try { & $Body 2>&1 | ForEach-Object { Write-Host "  $_" } } finally { $ErrorActionPreference = $Saved }
    if ($LASTEXITCODE -eq 0) { Write-Host "PASS $Name" } else { Write-Host "FAIL $Name ($LASTEXITCODE)"; $script:Failures++ }
}

if (Test-Path $Work) { throw "$Work exists" }
$Repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Archive = (Resolve-Path $Archive).Path
$Tools = (Resolve-Path $Tools).Path
$Tree = Join-Path $Work "tree"
$Bin = Join-Path $Tree "bin"
$Models = Join-Path $Work "models"
$State = Join-Path $Work "node"
New-Item -ItemType Directory -Force -Path $Tree, $Models, $State | Out-Null
$Package = Join-Path $Tools "ragon-node-package.exe"

Step "the archive is whole" { & $Package verify --archive $Archive }
Step "it stages into a node" { & $Package stage --archive $Archive --tree $Tree --models $Models }
Step "its models go into the model store" { & $Package apply-models --models $Models }
if ($Failures) { exit $Failures }

# Only a fresh CI node may run the removal below. Resolve the user's command through
# the staged machine PATH, away from the checkout and without the runner's Python.
if ((Get-Service RagonAdvisor -ErrorAction SilentlyContinue) -or
    (Test-Path (Join-Path $env:SystemRoot "RagonAdvisor")) -or
    (Get-NetFirewallRule -Name Ragon-Advisor-Link -ErrorAction SilentlyContinue)) {
    throw "the Advisor proof needs a machine without an Advisor setup"
}
$SavedPath = $env:Path
$SavedProfile = $env:USERPROFILE
$SavedConfig = $env:DREAMFERENCE_CONFIG_PATH
Push-Location $Work
try {
    $env:Path = "$Bin;$env:SystemRoot\System32;$env:SystemRoot\System32\WindowsPowerShell\v1.0"
    $env:USERPROFILE = (New-Item -ItemType Directory -Path "proof profile").FullName
    $env:DREAMFERENCE_CONFIG_PATH = Join-Path $env:USERPROFILE "config.toml"
    Set-Content -Encoding ascii -Path $env:DREAMFERENCE_CONFIG_PATH -Value "[features]", "advisor_windows_pair = false"
    if ((Get-Command ragon-admin -CommandType Application).Source -ne (Join-Path $Bin "ragon-admin.exe")) {
        throw "the node did not supply the documented ragon-admin"
    }
    function Check-Advisor($Words, $Code, $Expected) {
        $Said = (& ragon-admin @Words | Out-String)
        if ($LASTEXITCODE -ne $Code -or -not $Said.Contains($Expected)) {
            throw "ragon-admin $Words returned $LASTEXITCODE ($Expected expected): $Said"
        }
    }
    # Without the switch 0.9.12 has no Advisor on Windows; the runtime that 0.9.13 needs is checked below.
    $Later = "The Advisor for Windows comes in Ragon 0.9.13."
    Check-Advisor @("advisor", "setup", "--half", "0", "--peer", "SECOND") 1 $Later
    Check-Advisor @("advisor", "status") 3 "not set up. $Later"
    Check-Advisor @("advisor", "remove") 0 $Later
    & "$Bin\advisor-runtime\python.exe" -c "import torch; from safetensors.torch import save; from dreamference.advisor.windows_pair_storage import WindowsPairStorage; assert save(WindowsPairStorage.encode('matrix', torch.ones((1,16), dtype=torch.bfloat16)))"
    if ($LASTEXITCODE) { throw "the packaged runtime cannot convert Advisor weights" }
} finally {
    $env:Path = $SavedPath
    $env:USERPROFILE = $SavedProfile
    $env:DREAMFERENCE_CONFIG_PATH = $SavedConfig
    Pop-Location
}

# The supervisor is ragon.exe on a node, beside the sidecars: descriptors name files from its folder.
Copy-Item (Join-Path $Tools "ragon-supervisor.exe"), (Join-Path $Tools "ragon-standin-engine.exe") $Bin
$Supervisor = Join-Path $Bin "ragon-supervisor.exe"
# ragon.exe also browses the network for another forge and hands the answer over; the supervisor crate's
# own program does not. The forge gets the answer of a network without one.
$Forge = Join-Path $Bin "sidecars\forge.json"
$Text = [IO.File]::ReadAllText($Forge)
$Told = $Text.Replace('"{port:ssh}"', '"{port:ssh}", "--found", "{state_dir}/found.json"')
if ($Told -eq $Text) { throw "forge.json has no {port:ssh} argument" }
[IO.File]::WriteAllText($Forge, $Told)
[IO.File]::WriteAllText((Join-Path $State "found.json"), "[]")
$Line = "server run --state-dir `"$State`" --port 18000 --sidecars-dir `"$Bin\sidecars`" -- `"$Bin\ragon-standin-engine.exe`" --port 18000"
# Give the archive proof a fixed fleet memory reading on shared hosted runners.
$SavedProofMemory = $env:RAGON_SUPERVISOR_PROOF_AVAILABLE_BYTES
try {
    $env:RAGON_SUPERVISOR_PROOF_AVAILABLE_BYTES = [string](32GB)
    $Node = Start-Process $Supervisor -ArgumentList $Line -PassThru -NoNewWindow
} finally {
    $env:RAGON_SUPERVISOR_PROOF_AVAILABLE_BYTES = $SavedProofMemory
}
try {
    Step "every sidecar of the archive becomes healthy" { & $Package health --state-dir $State --ragon $Supervisor --bin $Bin --since-s 60 }
    Step "search answers" { & curl.exe -sS --fail --max-time 10 http://127.0.0.1:8888/config }
    # On a small node voice runs on demand, one such sidecar at a time: this asks for it.
    Step "voice starts again when asked" { & $Package health --state-dir $State --ragon $Supervisor --ids voice }
    Step "voice transcribes" { & python (Join-Path $Repo "tests\speech_conformance.py") --sidecar http://127.0.0.1:8100 }
} finally {
    Get-Content (Join-Path $State "sidecars.txt") -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "  $_" }
    if ($Failures) {
        Get-ChildItem $State -Recurse -File -Filter *.log -ErrorAction SilentlyContinue | ForEach-Object {
            Write-Host "== $($_.Name)"
            Get-Content $_.FullName -Tail 40 | ForEach-Object { Write-Host "  $_" }
        }
    }
    New-Item -ItemType File -Force -Path (Join-Path $State "stop") | Out-Null
    if (-not $Node.WaitForExit(60000)) { Write-Host "FAIL the node stops"; $Failures++; $Node.Kill() }
}
Step "image search makes vectors with the archive's model" {
    & (Join-Path $Bin "ragon-image-search.exe") embedder-check --model-dir (Join-Path $Models "siglip-base-patch16-224") --cpu
}
Step "the forge serves a repository" { & python (Join-Path $Repo "tests\forge_sidecar_live.py") --stage $Bin --platform windows }
Step "the models stay" { & $Package commit-models --models $Models }
Write-Host "$Failures failure(s)"
exit $Failures
