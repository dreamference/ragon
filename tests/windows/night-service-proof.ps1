# The services beside a Windows node on a real machine (trackers #1441, #3882, #3885): build and tests,
# the installer's checks, and a node whose services start through the guard of update rollback.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\night-service-proof.ps1 -Disposable
#
# -Part names some of build,installer,guarded,older; without it all four run, in this order.
# -Bin is a folder with ragon.exe and ragon-rescue.exe of this commit; without it that of the build.
# -Older is the release that "older" installs. It has no night service of its own.
#
# It needs an administrator, and Python, Cargo and Git for "build". It makes the services
# ragon-night-proof, -jobs and -night, the folders Ragon-Night-Proof, Ragon-Generations and
# Ragon-Update, and in "older" a whole node. So it refuses a machine that has any of them or a node, and
# compares what is registered and what is in these folders before and after.
#
# Expected output: one line "ok   ..." for each check, no line "FAIL ...", and as the last line
#   night-service-proof: PASS (build installer guarded older), <n> checks, nothing left behind
# with exit code 0. A part that did not run is not named there. Windows PowerShell 5.1; ASCII.
param(
    [string]$Part = "build,installer,guarded,older",
    [string]$Bin = "",
    [string]$Older = "v0.9.11",
    [switch]$Disposable
)
$ErrorActionPreference = "Stop"
$Parts = @($Part -split "[, ]+")
foreach ($One in $Parts) { if ($One -notin @("build", "installer", "guarded", "older")) { throw "no part is called $One" } }
$Repo = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Name = "ragon-night-proof"
$Night = "$Name-night"
$Root = Join-Path $env:ProgramFiles "Ragon-Night-Proof"
$Data = Join-Path $env:ProgramData "Ragon-Night-Proof"
$Kept = Join-Path $env:ProgramFiles "Ragon-Generations"
$Record = Join-Path $env:ProgramData "Ragon-Update"
$Rescue = Join-Path $Kept "ragon-rescue.exe"
$Policy = Join-Path $Data "web\.config\dreamference\config.toml"
$Port = 18473
$script:Checks = 0
$script:Failed = 0

function Check([string]$What, $Actual, $Expected) {
    $script:Checks++
    if ("$Actual" -ceq "$Expected") { Write-Host "ok   $What"; return }
    $script:Failed++
    Write-Host "FAIL $What`n   expected: $Expected`n   actual:   $Actual"
}

# Runs a program and returns its lines; $LASTEXITCODE says how it ended.
function Invoke-Program([string]$Program, [string[]]$Words) {
    $Before = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try { return @(& $Program @Words 2>&1 | ForEach-Object { "$_" }) } finally { $ErrorActionPreference = $Before }
}

function Wait-For([string]$What, [scriptblock]$Is, [int]$Seconds = 60) {
    $Until = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Is) -and (Get-Date) -lt $Until) { Start-Sleep -Milliseconds 500 }
    Check $What ([bool](& $Is)) $true
}

function Get-Registered([string]$Service) {
    return Get-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$Service" -ErrorAction SilentlyContinue
}
function Get-Line([string]$Service) { return [string](Get-Registered $Service).ImagePath }
function Get-ServicePid([string]$Service) {
    $Found = Get-CimInstance Win32_Service -Filter "Name='$Service'"
    if ($Found -and $Found.State -eq "Running") { return [int]$Found.ProcessId }
    return 0
}
function Get-ServiceSid([string]$Service) {
    return (New-Object Security.Principal.NTAccount("NT SERVICE", $Service)).Translate([Security.Principal.SecurityIdentifier]).Value
}

# What this script and a node could leave behind.
function Get-Inventory {
    $Found = @()
    $Found += @(Get-ChildItem "HKLM:\SYSTEM\CurrentControlSet\Services" | Where-Object { $_.PSChildName -like "*ragon*" } |
        ForEach-Object { "service $($_.PSChildName) $(Get-Line $_.PSChildName)" })
    foreach ($Folder in @($Root, $Data, $Kept, $Record, (Join-Path $env:ProgramFiles "Ragon"), (Join-Path $env:ProgramData "Ragon"), "C:\Ragon")) {
        if (Test-Path -LiteralPath $Folder) { $Found += "folder $Folder" }
    }
    $Found += @(Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "Ragon-*" } | ForEach-Object { "rule $($_.Name)" })
    $Found += @(Get-ScheduledTask -ErrorAction SilentlyContinue | Where-Object { $_.TaskName -like "Ragon*" } | ForEach-Object { "task $($_.TaskName)" })
    $Found += @(Get-LocalUser | Where-Object { $_.Name -like "*ragon*" } | ForEach-Object { "account $($_.Name)" })
    $Found += "path $([Environment]::GetEnvironmentVariable('Path', 'Machine'))"
    return ($Found | Sort-Object) -join "`n"
}

function Assert-Free {
    $Taken = @()
    foreach ($Service in @("ragon-node", "ragon-node-jobs", "ragon-node-night", $Name, "$Name-jobs", $Night)) {
        if (Get-Registered $Service) { $Taken += "the service $Service" }
    }
    $Folders = @($Root, $Data, $Kept, $Record, (Join-Path $env:ProgramFiles "Ragon\current"))
    # "older" removes the node it installed with its data, so there may be none of anybody else.
    if ($Parts -contains "older") { $Folders += @((Join-Path $env:ProgramFiles "Ragon"), (Join-Path $env:ProgramData "Ragon"), "C:\Ragon") }
    foreach ($Folder in $Folders) {
        if (Test-Path -LiteralPath $Folder) { $Taken += $Folder }
    }
    if ($Taken) { throw "not a machine for this proof, it has $($Taken -join ', '). Nothing was changed." }
}

# The results of `cargo test`: every named test ran, and none failed.
function Check-Tests([string]$What, [string[]]$Lines, [int]$Code, [string[]]$Named) {
    $Results = @($Lines | Where-Object { $_ -match "^test result: " })
    $Passed = 0
    foreach ($Line in $Results) { if ($Line -match "(\d+) passed") { $Passed += [int]$Matches[1] } }
    Write-Host "     ${What}: $Passed passed in $($Results.Count) programs"
    Check "${What}: exit code" $Code 0
    Check "${What}: some test ran" ($Passed -gt 0) $true
    foreach ($Test in $Named) { Check "${What}: $Test" (@($Lines -match "^test $([regex]::Escape($Test)) \.\.\. ok").Count) 1 }
}

function Invoke-Build {
    Push-Location $Repo
    try {
        Invoke-Program "python" @("-c", "import sys; from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as B; sys.exit(0 if B.build(force=True) else 1)") | Select-Object -Last 15 | Write-Host
        Check "the launcher builds" $LASTEXITCODE 0
        $Env = Invoke-Program "python" @("-c", "import json, os; from dreamference.runner.codex_branded_builder import BUILD_CACHE_DIR as C, CodexBrandedBuilder as B; src = os.path.join(C, 'src'); print('ENV' + json.dumps(dict(B.fetch_rusty_v8(src), RAGON_EXPORT=os.path.join(src, 'codex-rs'), CARGO_TARGET_DIR=os.path.join(C, 'target'), CARGO_PROFILE_RELEASE_DEBUG='none', CARGO_PROFILE_RELEASE_STRIP='debuginfo', BUILT=os.path.dirname(str(B.executable_path())))))")
        $Values = (@($Env -match "^ENV")[0]).Substring(3) | ConvertFrom-Json
        $Saved = @{}
        foreach ($Value in $Values.PSObject.Properties) {
            $Saved[$Value.Name] = [Environment]::GetEnvironmentVariable($Value.Name)
            [Environment]::SetEnvironmentVariable($Value.Name, $Value.Value)
        }
        try {
            Set-Location $Values.RAGON_EXPORT
            $Lines = Invoke-Program "cargo" @("test", "--release", "-p", "ragon-launcher")
            Check-Tests "launcher" $Lines $LASTEXITCODE @()
            $Lines = Invoke-Program "cargo" @("test", "--release", "-p", "ragon-supervisor", "--lib")
            Check-Tests "supervisor" $Lines $LASTEXITCODE @(
                "beside::tests::the_set_up_makes_the_service_and_guards_it_where_the_node_is_guarded",
                "beside::tests::a_worker_that_this_node_started_ends_when_its_registration_becomes_anothers",
                "beside::tests::a_worker_that_may_run_is_never_reported_gone",
                "night_service::tests::the_air_gap_stops_the_running_night_service_and_its_end_brings_it_back")
            $Drills = @("registered::a_night_task_of_the_service_reads_none_of_its_keys",
                "registered::a_job_of_the_service_reads_none_of_its_keys",
                "registered::a_service_of_another_program_with_the_job_services_name_is_left_alone",
                "registered::an_uninstall_refuses_another_programs_service_and_leaves_its_profile")
            foreach ($Drill in $Drills) {
                $Lines = Invoke-Program "cargo" @("test", "--release", "-p", "ragon-supervisor", "--test", "drills", "--", "--exact", "--include-ignored", $Drill)
                Check-Tests "drill" $Lines $LASTEXITCODE @($Drill)
            }
        } finally {
            foreach ($Key in $Saved.Keys) { [Environment]::SetEnvironmentVariable($Key, $Saved[$Key]) }
        }
        # Its own crate, outside the workspace: a copy without the manifest above it.
        $Copy = Join-Path $env:TEMP "ragon-night-proof-crate"
        if (Test-Path -LiteralPath $Copy) { throw "$Copy is there already" }
        Copy-Item -Recurse -LiteralPath (Join-Path $Repo "ragon-rs\update-rollback") -Destination $Copy
        try {
            Set-Location $Copy
            $Lines = Invoke-Program "cargo" @("test", "--test", "service_guard")
            Check-Tests "guard" $Lines $LASTEXITCODE @(
                "a_service_made_after_the_set_up_gets_its_guard",
                "a_guarded_service_that_was_made_anew_gets_its_guard_again",
                "what_cannot_get_a_guard_stays_as_it_was_and_the_answer_says_why")
        } finally {
            Set-Location $Repo
            Remove-Item -Recurse -Force -LiteralPath $Copy
        }
        return [string]$Values.BUILT
    } finally { Pop-Location }
}

function Invoke-Script([string]$What, [string[]]$Words, [string]$Expected) {
    $Lines = Invoke-Program "powershell.exe" (@("-NoProfile", "-ExecutionPolicy", "Bypass", "-File") + $Words)
    $Code = $LASTEXITCODE
    $Lines | Where-Object { $_ -match "FAIL|not ok" } | Select-Object -First 20 | Write-Host
    $Lines | Select-Object -Last 1 | Write-Host
    Check "${What}: exit code" $Code 0
    if ($Expected) { Check "${What}: says so" (@($Lines -match $Expected).Count -gt 0) $true }
}

function Set-Closed([string]$Folder) {
    Invoke-Program "icacls.exe" @($Folder, "/inheritance:r", "/grant:r", "*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F", "*S-1-5-32-545:(OI)(CI)RX") | Out-Null
    if ($LASTEXITCODE) { throw "icacls failed for $Folder" }
    Invoke-Program "icacls.exe" @($Folder, "/setowner", "*S-1-5-32-544", "/T", "/Q") | Out-Null
    if ($LASTEXITCODE) { throw "icacls failed for the owner of $Folder" }
}

function Set-AirGap([string]$Level) {
    [IO.File]::WriteAllText($Policy, "ragon_airgapped = `"$Level`"`n")
}

# The programs that run as the account of the night service.
function Get-NightPrograms {
    return @(Get-Process -IncludeUserName -ErrorAction SilentlyContinue | Where-Object { "$($_.UserName)" -eq "NT SERVICE\$Night" })
}

function Remove-Guarded {
    foreach ($Service in @($Name, "$Name-jobs", $Night)) {
        if (-not (Get-Registered $Service)) { continue }
        Invoke-Program "sc.exe" @("stop", $Service) | Out-Null
        $Until = (Get-Date).AddSeconds(60)
        while ((Get-ServicePid $Service) -and (Get-Date) -lt $Until) { Start-Sleep -Milliseconds 500 }
        Invoke-Program "sc.exe" @("delete", $Service) | Out-Null
    }
    Get-NetFirewallRule -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "Ragon-Node-$Name-*" } | Remove-NetFirewallRule
    # Assert-Free found none of these, so each is this script's own.
    foreach ($Folder in @($Root, $Data, $Record, $Kept)) {
        for ($Try = 0; (Test-Path -LiteralPath $Folder) -and $Try -lt 20; $Try++) {
            Remove-Item -Recurse -Force -LiteralPath $Folder -ErrorAction SilentlyContinue
            if (Test-Path -LiteralPath $Folder) { Start-Sleep -Milliseconds 500 }
        }
    }
}

function Test-Guarded([string]$Programs) {
    $Ragon = Join-Path $Root "current\bin\ragon.exe"
    $Engine = Join-Path $Root "current\engine\ragon-standin-engine.exe"
    $State = Join-Path $Data "node"
    $Jobs = Join-Path $Data "jobs"
    foreach ($Folder in @((Split-Path $Ragon), (Split-Path $Engine), $State, $Jobs, (Split-Path $Policy), $Kept, (Join-Path $Record "services"))) {
        New-Item -ItemType Directory -Force -Path $Folder | Out-Null
    }
    Copy-Item (Join-Path $Programs "*.exe") (Split-Path $Ragon)
    # The crate builds alone in a copy, without the manifest above it.
    $Copy = Join-Path $Data "standin"
    New-Item -ItemType Directory -Force -Path $Copy | Out-Null
    foreach ($Crate in @("supervisor", "airgapped", "safegit", "log", "node-package", "vectors")) {
        Copy-Item -Recurse -LiteralPath (Join-Path $Repo "ragon-rs\$Crate") -Destination (Join-Path $Copy $Crate)
    }
    Push-Location (Join-Path $Copy "supervisor")
    $SavedTarget = $env:CARGO_TARGET_DIR
    try {
        $env:CARGO_TARGET_DIR = Join-Path $Copy "target"
        Invoke-Program "cargo" @("build", "--release", "--bin", "ragon-standin-engine") | Select-Object -Last 3 | Write-Host
        Check "the stand-in engine builds" $LASTEXITCODE 0
        Copy-Item (Join-Path $Copy "target\release\ragon-standin-engine.exe") $Engine
    } finally { $env:CARGO_TARGET_DIR = $SavedTarget; Pop-Location }
    Set-AirGap "off"
    $Server = @("--name", $Name, "--state-dir", $State, "--port", "$Port")

    Write-Host "== a node without update rollback"
    # As install.ps1 does it: only the service of an advertising node has the Night Shift member.
    $Advertise = @("--advertise", [guid]::NewGuid().ToString())
    Invoke-Program $Ragon (@("server", "install") + $Server + $Advertise + @("--jobs-dir", $Jobs, "--", $Engine, "--port", "$Port")) | Write-Host
    Check "server install" $LASTEXITCODE 0
    $Own = Get-Line $Night
    Check "the night service starts the node's program" $Own.StartsWith("`"$Ragon`" night node --service $Night ", [StringComparison]::OrdinalIgnoreCase) $true
    Check "as an account of its own" (Get-Registered $Night).ObjectName "NT SERVICE\$Night"

    Write-Host "== update rollback is set up"
    # The parts of a set-up that the guard reads. The kept version is the same program in its own folder.
    Copy-Item (Join-Path $Programs "ragon-rescue.exe") $Rescue
    New-Item -ItemType Directory -Force -Path (Join-Path $Kept "proof") | Out-Null
    Copy-Item -Recurse (Join-Path $Root "current") (Join-Path $Kept "proof\node")
    $Place = @{ format = 1; installed = @{ client = $null; app = $null; node = $Root; venv = $null; user = $null }; config = $null }
    $Stable = @{
        format = 0; state = "stable"; installed = @{ id = "proof"; version = "proof"; manifest = "" }; previous = $null; activated = 0
        operation = $null; target = $null; operation_id = ""; asked_by = "proof"; was_healthy = $true; returning = $false; retries = 0
        result = ""; leftovers = @(); boot = $null; watchdog = $null
    }
    [IO.File]::WriteAllText((Join-Path $Record "place.json"), (ConvertTo-Json -Depth 5 $Place))
    [IO.File]::WriteAllText((Join-Path $Record "record.json"), (ConvertTo-Json -Depth 5 $Stable))
    Set-Closed $Record
    Set-Closed $Kept
    foreach ($Service in @($Name, "$Name-jobs", $Night)) {
        $Before = Get-Line $Service
        $Said = Invoke-Program $Rescue @("--guard=$Service")
        Check "$Service gets its guard ($Said)" $LASTEXITCODE 0
        Check "$Service starts through it" (Get-Line $Service) "`"$Rescue`" --start=$Service -- $Before"
    }
    $Said = Invoke-Program $Rescue @("--guard=Spooler")
    Check "another program's service gets none" $LASTEXITCODE 1

    Write-Host "== an elevated start makes a missing night service, with its guard"
    Invoke-Program "sc.exe" @("delete", $Night) | Out-Null
    Check "it is gone" ([bool](Get-Registered $Night)) $false
    Invoke-Program $Ragon (@("server", "start") + $Server + @("--wait", "60")) | Write-Host
    Check "server start" $LASTEXITCODE 0
    Check "it is there and guarded" (Get-Line $Night) "`"$Rescue`" --start=$Night -- $Own"
    Check "its own line is saved for the update and its undo" ([IO.File]::ReadAllText((Join-Path $Record "services\$Night.service"))) $Own
    Wait-For "it runs" { (Get-ServicePid $Night) -ne 0 }
    $Program = [string](Get-Process -Id (Get-ServicePid $Night)).Path
    Check "from the kept version" $Program (Join-Path $Kept "proof\node\bin\ragon.exe")
    $Line = Get-Line $Night
    Invoke-Program $Ragon (@("server", "start") + $Server + @("--wait", "60")) | Out-Null
    Check "a second start leaves it" (Get-Line $Night) $Line

    Write-Host "== the air gap"
    Set-AirGap "on"
    Wait-For "on: the night service stops" { (Get-ServicePid $Night) -eq 0 }
    Wait-For "on: no program of its account is left" { (Get-NightPrograms).Count -eq 0 }
    Start-Sleep -Seconds 20
    Check "on: it stays stopped" (Get-ServicePid $Night) 0
    Set-AirGap "off"
    Wait-For "off: it runs again" { (Get-ServicePid $Night) -ne 0 } 120

    Write-Host "== the registration becomes another program's"
    $Old = Get-ServicePid $Night
    Invoke-Program "sc.exe" @("config", $Night, "binPath=", "C:\Windows\System32\cmd.exe /c exit") | Out-Null
    Wait-For "the worker that the node started stops" { -not (Get-Process -Id $Old -ErrorAction SilentlyContinue) }
    Start-Sleep -Seconds 20
    Check "and nothing is started" (Get-ServicePid $Night) 0
    $Said = (Invoke-Program $Ragon (@("server", "start") + $Server + @("--wait", "60"))) -join " "
    Check "a start says whose it is" ($Said -like "*$Night*") $true
    Check "and leaves it" (Get-Line $Night) "C:\Windows\System32\cmd.exe /c exit"
    Set-ItemProperty -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\$Night" -Name ImagePath -Value $Line
    Wait-For "given back, it runs again" { (Get-ServicePid $Night) -ne 0 } 120

    Write-Host "== the uninstall"
    Invoke-Program $Ragon (@("server", "uninstall") + $Server) | Write-Host
    Check "server uninstall" $LASTEXITCODE 0
    foreach ($Service in @($Name, "$Name-jobs", $Night)) { Check "$Service is gone" ([bool](Get-Registered $Service)) $false }
}

function Test-Older {
    $Install = Join-Path $Repo "install.ps1"
    $Foreign = "ragon-node-night"
    Invoke-Program "sc.exe" @("create", $Foreign, "binPath=", "C:\Windows\System32\cmd.exe /c exit", "obj=", "NT SERVICE\$Foreign", "start=", "demand") | Out-Null
    if ($LASTEXITCODE) { throw "the stand-in for another program's service was not made" }
    $Line = Get-Line $Foreign
    try {
        Invoke-Program "powershell.exe" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $Install, "-Role", "node", "-Version", $Older) | Select-Object -Last 15 | Write-Host
        Check "install.ps1 -Role node -Version $Older" $LASTEXITCODE 0
        $Sid = Get-ServiceSid $Foreign
        $State = Join-Path $env:ProgramData "Ragon"
        $Folders = @($State) + @(Get-ChildItem -Recurse -Directory -Force -LiteralPath $State -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
        $Given = @($Folders | Where-Object { (Get-Acl -LiteralPath $_).Sddl -like "*$Sid*" })
        Check "no folder of the node names the other program's account" ($Given -join ", ") ""
        $NodeSid = Get-ServiceSid "ragon-node"
        foreach ($Folder in @("homes", "logs", "reports")) {
            Check "night\$Folder belongs to the node's account" ((Get-Acl -LiteralPath (Join-Path $State "night\$Folder")).Sddl -like "*$NodeSid*") $true
        }
    } finally {
        Invoke-Program "powershell.exe" @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $Install, "-Role", "node", "-Uninstall", "-RemoveData") | Select-Object -Last 5 | Write-Host
        Check "the node is uninstalled" $LASTEXITCODE 0
        Check "and the other program's service stays as it was" (Get-Line $Foreign) $Line
        Invoke-Program "sc.exe" @("delete", $Foreign) | Out-Null
    }
}

$Who = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $Disposable) { throw "this makes and removes services and a node: pass -Disposable on a machine that may have them" }
if (-not $Who.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw "this needs an administrator" }
Assert-Free
$Inventory = Get-Inventory
$Done = @()
try {
    if ($Parts -contains "build") {
        Write-Host "=== build"
        $Built = @(Invoke-Build)[-1]
        if (-not $Bin) { $Bin = $Built }
        $Done += "build"
    }
    if ($Parts -contains "installer") {
        Write-Host "=== installer"
        Invoke-Script "install-node.tests.ps1" @((Join-Path $PSScriptRoot "install-node.tests.ps1")) "^(\d+) of \1 checks passed$"
        Invoke-Script "node-proof.ps1 -Mode fixture" @((Join-Path $PSScriptRoot "node-proof.ps1"), "-Mode", "fixture") ""
        Invoke-Script "node-proof.ps1 -Mode checks" @((Join-Path $PSScriptRoot "node-proof.ps1"), "-Mode", "checks") ""
        $Done += "installer"
    }
    if ($Parts -contains "guarded") {
        Write-Host "=== guarded"
        foreach ($Program in @("ragon.exe", "ragon-rescue.exe")) {
            if (-not $Bin -or -not (Test-Path -LiteralPath (Join-Path $Bin $Program))) { throw "-Bin has no $Program" }
        }
        try { Test-Guarded (Resolve-Path $Bin).Path } finally { Remove-Guarded }
        $Done += "guarded"
    }
    if ($Parts -contains "older") {
        Write-Host "=== older"
        Test-Older
        $Done += "older"
    }
} finally {
    Check "nothing is left behind" (Get-Inventory) $Inventory
}
if ($script:Failed) {
    Write-Host "night-service-proof: FAIL, $($script:Failed) of $($script:Checks) checks failed"
    exit 1
}
Write-Host "night-service-proof: PASS ($($Done -join ' ')), $($script:Checks) checks, nothing left behind"
