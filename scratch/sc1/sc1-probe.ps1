# SC1 probe (specs/DREAMFERENCE_RAGON_NODE_SIDECARS.md, W4): does a WSL2 distribution start and
# keep running under a non-administrator service account with nobody signed in? Run elevated,
# over ssh or in a console, one phase at a time (docs/dev/wsl-service-probe.md has the order).
#
#   -Phase snapshot   print the box's state lines (services, tasks, users, profiles, features, rights)
#   -Phase enable     enable VirtualMachinePlatform and Microsoft-Windows-Subsystem-Linux, no restart
#   -Phase setup      accounts, rights, the host binary, the services and the startup tasks
#   -Phase start      start each variant through the service manager or the task scheduler
#   -Phase check      evidence: who runs, in which session, heartbeat age, the payload's log
#   -Phase cycle      wsl --shutdown as the administrator, then restart every variant (WSL only)
#   -Phase arm-boot   services to automatic start (the tasks already trigger at startup)
#   -Phase afterboot  check, plus the boot time and the first payload line after it
#   -Phase cleanup    unregister the distributions as their accounts, remove everything setup made
#   -Phase disable    the rollback of enable (no restart forced)
#
# -Payload standin runs a cmd loop instead of WSL: it rehearses the accounts and start paths on a
# box without WSL. -Payload wsl imports a throwaway Alpine distribution per variant AS the variant's
# account, starts it with the supervisor's one-shot arguments (ragon-rs/supervisor distribution.rs:
# -d <name> --exec true), lists what is still running at +0/+20/+60/+180 s, then holds it with a
# keep-alive loop. -DryRun prints every change and makes none.
#
# Ownership: setup records every resource it creates (users with their SIDs, services, tasks,
# distributions, directories) in a ledger outside the base folder. It refuses to start when a
# user, service, task or the base folder of the same name exists and the ledger does not list
# it, and cleanup removes only what the ledger lists and verifies (SID, host path) first.
# Failures: a failed step or native command stops the phase (exit 1). The only refusals that do
# not are the variants' marked MayRefuse, which are recorded as OUTCOME lines.
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("snapshot", "enable", "setup", "start", "check", "cycle", "arm-boot", "afterboot", "cleanup", "disable")]
    [string]$Phase,
    [ValidateSet("standin", "wsl")]
    [string]$Payload = "wsl",
    [string[]]$Variants = @(),
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$Base = "C:\ProgramData\RagonSc1"
$Bin = Join-Path $Base "bin"
$Host_ = Join-Path $Bin "sc1-host.exe"
$TaskPath = "\RagonSc1\"
$SvcUser = "RagonSc1Svc"
$TaskUser = "RagonSc1Task"
$RootfsName = "alpine-minirootfs-3.25.0-x86_64.tar.gz"
$RootfsUrl = "https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/$RootfsName"
$RootfsSha = "2ca566adec81d9e0002c2a50366c3a139236bfc9b5763165fd02809613bab568"
$Rootfs = Join-Path $Base $RootfsName
$AdminDistro = "SC1-admin"
$Ledger = "C:\ProgramData\RagonSc1-ledger.txt"
$Csc = Join-Path $env:SystemRoot "Microsoft.NET\Framework64\v4.0.30319\csc.exe"

# kind: service or task; account: the identity; logon: for tasks, Password, S4U or ServiceAccount.
$AllVariants = [ordered]@{
    "svc-virtual"  = @{ Kind = "service"; Account = "NT SERVICE\RagonSc1-svc-virtual"; Logon = "" }
    "svc-user"     = @{ Kind = "service"; Account = ".\$SvcUser"; Logon = "" }
    "task-user"    = @{ Kind = "task"; Account = $TaskUser; Logon = "Password" }
    "task-s4u"     = @{ Kind = "task"; Account = $TaskUser; Logon = "S4U"; MayRefuse = $true }
    "task-virtual" = @{ Kind = "task"; Account = "NT SERVICE\RagonSc1-svc-virtual"; Logon = "ServiceAccount"; MayRefuse = $true }
}
# powershell -File passes "a,b" as one string: split it here.
$Variants = @($Variants | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($Variants.Count -eq 0) { $Variants = @($AllVariants.Keys) }
foreach ($V in $Variants) { if (-not $AllVariants.Contains($V)) { throw "unknown variant $V (one of $($AllVariants.Keys -join ', '))" } }

function Say([string]$Text) { Write-Output ("{0} {1}" -f (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ"), $Text) }

# Every change goes through here, so -DryRun prints the same steps and changes nothing. A failed
# action is reported and then re-thrown: the phase stops, so no later step runs on a failed one.
function Step([string]$Text, [scriptblock]$Action) {
    if ($DryRun) { Say "WOULD $Text"; return }
    Say "DO $Text"
    try { $Out = & $Action; if ($null -ne $Out) { $Out | ForEach-Object { "    $_" } } }
    catch { Say "  FAILED: $($_.Exception.Message)"; throw }
}

# Runs a native command. A non-zero exit throws unless the caller passes $AllowFail (a probe whose
# exit code is itself the answer); the output always ends with the "(exit N)" line.
function Native([string]$File, [string[]]$Arguments, [bool]$AllowFail = $false) {
    $Prev = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $env:WSL_UTF8 = "1"
    $Out = & $File @Arguments 2>&1 | ForEach-Object { "$_" -replace "`0", "" } | Where-Object { $_.Trim() -ne "" }
    $Code = $LASTEXITCODE
    $ErrorActionPreference = $Prev
    if ($Code -ne 0 -and -not $AllowFail) {
        $Tail = (@($Out) | Where-Object { $_ -notmatch "password" } | Select-Object -Last 3) -join " | "
        throw "$(Split-Path $File -Leaf) exited $Code : $Tail"
    }
    @($Out) + @("(exit $Code)")
}

# The ledger: one "kind|id|extra" line per resource this tool created. Cleanup touches nothing else.
function Own([string]$Kind, [string]$Id, [string]$Extra = "") {
    if (-not (Owned $Kind $Id)) { Add-Content -Encoding Ascii $Ledger "$Kind|$Id|$Extra" }
}
function Ledger-Lines { if (Test-Path $Ledger) { @(Get-Content $Ledger | Where-Object { $_ }) } else { @() } }
function Owned([string]$Kind, [string]$Id) { [bool](@(Ledger-Lines | Where-Object { $_ -like "$Kind|$Id|*" }).Count) }
function Owned-Extra([string]$Kind, [string]$Id) {
    $L = @(Ledger-Lines | Where-Object { $_ -like "$Kind|$Id|*" } | Select-Object -First 1)
    if ($L.Count) { ($L[0] -split "\|", 3)[2] } else { "" }
}
function Disown([string]$Kind, [string]$Id) {
    $Keep = @(Ledger-Lines | Where-Object { $_ -notlike "$Kind|$Id|*" })
    if ($Keep.Count) { Set-Content -Encoding Ascii $Ledger $Keep } else { Remove-Item $Ledger -ErrorAction SilentlyContinue }
}

$script:Unexpected = @()
function Outcome([string]$V, [string]$What, [string]$Detail) {
    Say "OUTCOME $V $What $Detail"
    if (-not $DryRun -and (Test-Path $Base)) { Add-Content -Encoding Ascii (Join-Path $Base "outcomes.txt") "$V $What $Detail" }
    if ($What -match "refused|failed|skipped" -and -not $AllVariants[$V].MayRefuse) { $script:Unexpected += "$V $What" }
}

function Require-Admin {
    $Id = [Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not ([Security.Principal.WindowsPrincipal]$Id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "run elevated (an administrator's PowerShell)"
    }
}

function Wsl-Ready {
    if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) { return $false }
    $Out = Native "wsl.exe" @("--status") $true
    return ($Out[-1] -eq "(exit 0)")
}

function Sid-Of([string]$Account) {
    try { (New-Object Security.Principal.NTAccount($Account)).Translate([Security.Principal.SecurityIdentifier]).Value } catch { "" }
}

function Signed-In {
    $Prev = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $Q = (& query.exe user 2>&1 | ForEach-Object { "$_" }) -join " / "
    $ErrorActionPreference = $Prev
    $Q
}

function New-Password {
    $Bytes = New-Object byte[] 24
    [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($Bytes)
    "aA1-" + ([Convert]::ToBase64String($Bytes) -replace '\+', '-' -replace '/', '_')
}

function Payload-Text([string]$V) {
    $D = "SC1-$V"
    $Dir = Join-Path (Join-Path $Base $V) "distro"
    if ($Payload -eq "standin") {
        return @("@echo off", "whoami", ":loop", "echo alive", "ping -n 11 127.0.0.1 >nul", "goto loop") -join "`r`n"
    }
    $Wait = { param($S) "ping -n $($S + 1) 127.0.0.1 >nul" }
    $Lines = @(
        "@echo off", "whoami",
        "echo === wsl --version", "wsl.exe --version",
        "echo === distributions this account sees before its import", "wsl.exe --list --verbose",
        # No parenthesised block: %errorlevel% inside one expands when the block is read, not after the import.
        "if exist `"$Dir\ext4.vhdx`" goto imported", "echo === import",
        "wsl.exe --import $D `"$Dir`" `"$Rootfs`" --version 2", "echo import exit %errorlevel%", ":imported",
        "echo === one-shot start, the supervisor's arguments", "wsl.exe -d $D --exec /bin/true", "echo one-shot exit %errorlevel%",
        "echo === running +0 s", "wsl.exe --list --running --quiet",
        (& $Wait 20), "echo === running +20 s", "wsl.exe --list --running --quiet",
        (& $Wait 40), "echo === running +60 s", "wsl.exe --list --running --quiet",
        (& $Wait 120), "echo === running +180 s", "wsl.exe --list --running --quiet",
        "echo === keep-alive",
        "wsl.exe -d $D --exec /bin/sh -c `"while :; do echo distro-alive uptime_s=`$(cut -d' ' -f1 /proc/uptime) kernel=`$(uname -r); sleep 30; done`"",
        "echo keep-alive exited %errorlevel%"
    )
    $Lines -join "`r`n"
}

function Unregister-Text([string]$V) {
    @("@echo off", "whoami", "wsl.exe --unregister SC1-$V", "echo unregister exit %errorlevel%", "wsl.exe --list --verbose") -join "`r`n"
}

function Variant-State([string]$V) {
    $Spec = $AllVariants[$V]
    if ($Spec.Kind -eq "service") {
        $S = Get-CimInstance Win32_Service -Filter "Name='RagonSc1-$V'" -ErrorAction SilentlyContinue
        if (-not $S) { return "service absent" }
        return "service state=$($S.State) start=$($S.StartMode) account=$($S.StartName) pid=$($S.ProcessId) exit=$($S.ExitCode)"
    }
    $T = Get-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction SilentlyContinue
    if (-not $T) { return "task absent" }
    $I = $T | Get-ScheduledTaskInfo
    "task state=$($T.State) logon=$($T.Principal.LogonType) user=$($T.Principal.UserId) last_run=$($I.LastRunTime) last_result=0x{0:X}" -f $I.LastTaskResult
}

function Variant-Name([string]$V) { "RagonSc1-$V" }
function Variant-Owned([string]$V) { (Owned "service" (Variant-Name $V)) -or (Owned "task" (Variant-Name $V)) }
function Norm-Account([string]$A) { (($A -replace '^\.\\', '') -replace ("^" + [regex]::Escape($env:COMPUTERNAME) + "\\"), '').ToLower() }
function Task-Folder-Exists {
    try { $Svc = New-Object -ComObject Schedule.Service; $Svc.Connect(); [void]$Svc.GetFolder($TaskPath.TrimEnd('\')); $true } catch { $false }
}
# Proves the service or task of this name is the one this tool registered: the host binary, the
# variant argument and the exact principal. $false = absent; a foreign object THROWS, so no
# caller stops, deletes or unregisters it.
function Variant-Verified([string]$V) {
    $Spec = $AllVariants[$V]; $N = Variant-Name $V
    if ($Spec.Kind -eq "service") {
        $S = Get-CimInstance Win32_Service -Filter "Name='$N'" -ErrorAction SilentlyContinue
        if (-not $S) { return $false }
        if ($S.PathName -notlike "*$Host_*" -or $S.PathName -notlike "*service $V") { throw "service $N does not run '$Host_ service $V' ($($S.PathName)): not ours, left alone" }
        if ((Norm-Account $S.StartName) -ne (Norm-Account $Spec.Account)) { throw "service $N runs as $($S.StartName), not $($Spec.Account): not ours, left alone" }
        return $true
    }
    $T = Get-ScheduledTask -TaskPath $TaskPath -TaskName $N -ErrorAction SilentlyContinue
    if (-not $T) { return $false }
    $A = @($T.Actions)[0]
    if (-not $A -or $A.Execute -ne $Host_ -or $A.Arguments -ne "run $V") { throw "task $N does not run '$Host_ run $V': not ours, left alone" }
    if ((Norm-Account $T.Principal.UserId) -ne (Norm-Account $Spec.Account)) { throw "task $N runs as $($T.Principal.UserId), not $($Spec.Account): not ours, left alone" }
    return $true
}
# A distribution is the tool's only after its own account imported it: the install path exists
# with its ext4.vhdx, and the account's log shows the import (or the vhdx was already ours).
function Distro-Path([string]$V) { Join-Path (Join-Path (Join-Path $Base $V) "distro") "ext4.vhdx" }
function Distro-AsAccount([string]$V) {
    $IdFile = Join-Path (Join-Path $Base $V) "identity.txt"
    if (-not (Test-Path $IdFile)) { return $false }
    $U = (@(Get-Content $IdFile | Where-Object { $_ -like "user=*" }) | Select-Object -First 1) -replace "^user=", ""
    [bool]($U -and ((Norm-Account $U) -eq (Norm-Account $AllVariants[$V].Account)))
}
function Confirm-Distro([string]$V) {
    if ($Payload -ne "wsl" -or $DryRun) { return }
    $Vhdx = Distro-Path $V
    $Log = Join-Path (Join-Path $Base $V) "payload.log"
    $Imported = (Test-Path $Vhdx) -and (Distro-AsAccount $V) -and (Test-Path $Log) -and [bool](@(Get-Content $Log) -match "import exit 0")
    if ($Imported) { Own "distro" "SC1-$V" $Vhdx }
}
function Distro-Verified([string]$V) {
    if (-not (Owned "distro" "SC1-$V")) { return $false }
    if ((Owned-Extra "distro" "SC1-$V") -ne (Distro-Path $V)) { throw "SC1-$V is listed with another install path ($(Owned-Extra 'distro' "SC1-$V")): not ours, left alone" }
    if (-not (Test-Path (Distro-Path $V))) { return $false }
    if (-not (Distro-AsAccount $V)) { throw "SC1-$V has no identity of its account $($AllVariants[$V].Account): not verified, left alone" }
    $true
}
function Variant-Present([string]$V) {
    if ($AllVariants[$V].Kind -eq "service") { [bool](Get-Service (Variant-Name $V) -ErrorAction SilentlyContinue) }
    else { [bool](Get-ScheduledTask -TaskPath $TaskPath -TaskName (Variant-Name $V) -ErrorAction SilentlyContinue) }
}

# Starts one variant and checks the host really came up (a fresh identity.txt): the outcome is
# recorded either way. A failure of a MayRefuse variant is an answer; any other one stops the phase
# (Assert-Expected, at the end of the phase).
function Start-Variant([string]$V) {
    if (-not $DryRun -and -not (Variant-Present $V)) { Outcome $V "start-skipped" "not registered"; return }
    $Since = (Get-Date).AddSeconds(-1)
    try {
        if ($AllVariants[$V].Kind -eq "service") { Step "start service RagonSc1-$V" { Start-Service "RagonSc1-$V"; Variant-State $V } }
        else { Step "start task RagonSc1-$V" { Start-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction Stop; Start-Sleep 3; Variant-State $V } }
        if ($DryRun) { return }
        $Id = Join-Path (Join-Path $Base $V) "identity.txt"
        $Until = (Get-Date).AddSeconds(30)
        while ((Get-Date) -lt $Until -and -not ((Test-Path $Id) -and (Get-Item $Id).LastWriteTime -ge $Since)) { Start-Sleep 2 }
        if ((Test-Path $Id) -and (Get-Item $Id).LastWriteTime -ge $Since) { Outcome $V "started" (Variant-State $V); Confirm-Distro $V }
        else { Outcome $V "failed" "no fresh identity.txt within 30 s: $(Variant-State $V)" }
    } catch { Outcome $V "failed" $_.Exception.Message }
}

function Assert-Expected {
    if ($script:Unexpected.Count -gt 0) { throw "unexpected outcomes (not a recorded refusal of a MayRefuse variant): $($script:Unexpected -join '; ')" }
}

function Stop-Variant([string]$V) {
    if (-not (Variant-Owned $V)) { return }
    if (-not (Variant-Verified $V)) { return }
    if ($AllVariants[$V].Kind -eq "service") {
        Step "stop service RagonSc1-$V" { if (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue) { Stop-Service "RagonSc1-$V" -Force -ErrorAction SilentlyContinue } }
    } else {
        Step "stop task RagonSc1-$V" {
            if (Get-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction SilentlyContinue) { Stop-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" }
            # A stopped task's program is killed without running stop.cmd: run it here as well.
            Get-CimInstance Win32_Process -Filter "Name='sc1-host.exe'" | Where-Object { $_.ExecutablePath -eq $Host_ -and $_.CommandLine -like "* run $V" } |
                ForEach-Object { & taskkill.exe /T /F /PID $_.ProcessId 2>&1 | Out-Null }
        }
    }
}

function Show-Variant([string]$V) {
    $Dir = Join-Path $Base $V
    Say "--- $V : $(Variant-State $V)"
    $Id = Join-Path $Dir "identity.txt"
    if (Test-Path $Id) { (Get-Content $Id) | ForEach-Object { "    identity $_" } } else { "    identity: none (the host never started)" }
    $Hb = Join-Path $Dir "heartbeat.txt"
    if (Test-Path $Hb) {
        $Age = [int]((Get-Date) - (Get-Item $Hb).LastWriteTime).TotalSeconds
        "    heartbeat age_s=$Age $((Get-Content $Hb) -join ' ')"
    }
    $Log = Join-Path $Dir "payload.log"
    if (Test-Path $Log) {
        $All = @(Get-Content $Log)
        "    payload.log lines=$($All.Count), first 40 and last 8:"
        $All | Select-Object -First 40 | ForEach-Object { "      $_" }
        if ($All.Count -gt 48) { "      ..."; $All | Select-Object -Last 8 | ForEach-Object { "      $_" } }
    }
}

function Phase-Snapshot {
    Get-CimInstance Win32_Service | Sort-Object Name | ForEach-Object { "service $($_.Name) $($_.State) $($_.StartMode) $($_.StartName)" }
    Get-ScheduledTask | Sort-Object TaskPath, TaskName | ForEach-Object { "task $($_.TaskPath)$($_.TaskName) $($_.State)" }
    Get-LocalUser | Sort-Object Name | ForEach-Object { "user $($_.Name) $($_.Enabled)" }
    Get-CimInstance Win32_UserProfile | Sort-Object LocalPath | ForEach-Object { "profile $($_.LocalPath)" }
    Get-WindowsOptionalFeature -Online | Where-Object { $_.FeatureName -match "VirtualMachinePlatform|Subsystem-Linux|HypervisorPlatform" } |
        Sort-Object FeatureName | ForEach-Object { "feature $($_.FeatureName) $($_.State)" }
    "path $Base exists=$(Test-Path $Base)"
    # An exclusive, unpredictable folder (New-Item fails when it exists); only it is removed.
    $TmpDir = Join-Path $env:TEMP ("sc1-secpol-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $TmpDir -ErrorAction Stop | Out-Null
    try {
        $Tmp = Join-Path $TmpDir "secpol.inf"
        & secedit.exe /export /cfg $Tmp /areas USER_RIGHTS /quiet | Out-Null
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path $Tmp)) { throw "secedit /export failed (exit $LASTEXITCODE): no user-rights listing" }
        Get-Content $Tmp | Where-Object { $_ -match "^(SeServiceLogonRight|SeBatchLogonRight)" } | ForEach-Object { "right $_" }
    } finally { Remove-Item -Recurse -Force $TmpDir -ErrorAction SilentlyContinue }
}

function Phase-Enable {
    Step "enable the Windows features VirtualMachinePlatform and Microsoft-Windows-Subsystem-Linux (no restart)" {
        Enable-WindowsOptionalFeature -Online -FeatureName VirtualMachinePlatform, Microsoft-Windows-Subsystem-Linux -All -NoRestart |
            ForEach-Object { "restart needed: $($_.RestartNeeded)" }
    }
    Say "restart the machine, then run -Phase setup (it installs the WSL package when wsl.exe cannot run yet)"
}

function Phase-Disable {
    Step "disable the Windows features VirtualMachinePlatform and Microsoft-Windows-Subsystem-Linux (no restart)" {
        Disable-WindowsOptionalFeature -Online -FeatureName VirtualMachinePlatform, Microsoft-Windows-Subsystem-Linux -NoRestart |
            ForEach-Object { "restart needed: $($_.RestartNeeded)" }
    }
    Say "the features go at the next restart"
}

function Need-Users {
    @($Variants | ForEach-Object { $AllVariants[$_].Account } | Where-Object { $_ -notlike "NT SERVICE\*" } | ForEach-Object { $_ -replace '^\.\\', '' } | Sort-Object -Unique)
}

# Setup refuses to touch anything it did not create: a user, service, task or folder of these names
# that the ledger does not list (or lists with another SID) is somebody else's. Nothing is changed.
function Assert-NoCollisions {
    $P = @()
    if ((Test-Path $Base) -and -not (Owned "dir" $Base)) { $P += "folder $Base exists and the ledger does not list it" }
    foreach ($U in (Need-Users)) {
        $E = Get-LocalUser $U -ErrorAction SilentlyContinue
        if ($E -and -not (Owned "user" $U)) { $P += "local user $U exists and the ledger does not list it" }
        elseif ($E -and (Owned-Extra "user" $U) -ne (Sid-Of $U)) { $P += "local user $U has another SID than the ledger's" }
    }
    $Names = @(); foreach ($V in $Variants) { $Names += @{ Kind = $AllVariants[$V].Kind; Name = "RagonSc1-$V" } }
    $Names += @{ Kind = "task"; Name = "RagonSc1-register" }
    foreach ($N in $Names) {
        if ($N.Kind -eq "service") { $Found = [bool](Get-Service $N.Name -ErrorAction SilentlyContinue) }
        else { $Found = [bool](Get-ScheduledTask -TaskPath $TaskPath -TaskName $N.Name -ErrorAction SilentlyContinue) }
        if ($Found -and -not (Owned $N.Kind $N.Name)) { $P += "$($N.Kind) $($N.Name) exists and the ledger does not list it" }
    }
    if ($Payload -eq "wsl" -and (Wsl-Ready) -and -not (Owned "distro" $AdminDistro) -and
        (@(Native "wsl.exe" @("--list", "--quiet") $true) -contains $AdminDistro)) { $P += "distribution $AdminDistro exists and the ledger does not list it" }
    if ($P.Count -gt 0) { throw "refusing to set up over resources this tool did not create: $($P -join '; ')" }
}

function Phase-Setup {
    if ($Payload -eq "wsl") {
        $Features = Get-WindowsOptionalFeature -Online | Where-Object { $_.FeatureName -match "^(VirtualMachinePlatform|Microsoft-Windows-Subsystem-Linux)$" }
        if (@($Features | Where-Object { $_.State -ne "Enabled" }).Count -gt 0) { throw "WSL's Windows features are not enabled: run -Phase enable and restart first" }
        if (-not (Wsl-Ready)) { Step "install the WSL package (wsl --update)" { Native "wsl.exe" @("--update") } }
        if (-not $DryRun -and -not (Wsl-Ready)) { throw "wsl.exe still reports a failed status after the package install: stopping before anything is created" }
        Step "record the WSL version" { Native "wsl.exe" @("--version") }
    }
    Assert-NoCollisions
    Step "record the base folder in the ledger and create $Bin" { Own "dir" $Base; New-Item -ItemType Directory -Force $Bin | Out-Null }
    Step "record the task folder $TaskPath in the ledger when this run is the one to create it" {
        if (-not (Task-Folder-Exists)) { Own "taskfolder" $TaskPath } else { "exists already: not ours unless the ledger lists it" }
    }
    Step "build $Host_ with the .NET Framework's csc" {
        if (Get-Process sc1-host -ErrorAction SilentlyContinue) { return "a variant runs: keeping the built host" }
        Copy-Item (Join-Path $PSScriptRoot "sc1-host.cs") (Join-Path $Bin "sc1-host.cs") -Force
        Native $Csc @("/nologo", "/target:exe", "/optimize", "/out:$Host_", "/r:System.ServiceProcess.dll", (Join-Path $Bin "sc1-host.cs"))
        if (-not (Test-Path $Host_)) { throw "csc reported success but $Host_ is missing" }
    }
    if ($Payload -eq "wsl") {
        Step "download $RootfsName and check its sha256" {
            if (-not (Test-Path $Rootfs)) {
                [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
                (New-Object Net.WebClient).DownloadFile($RootfsUrl, $Rootfs)
            }
            $Got = (Get-FileHash $Rootfs -Algorithm SHA256).Hash.ToLower()
            if ($Got -ne $RootfsSha) { Remove-Item $Rootfs; throw "sha256 mismatch: $Got" }
            "sha256 ok"
        }
        Step "import $AdminDistro as the administrator (the installer's route, SC3)" {
            $D = Join-Path $Base "admin-distro"
            Own "distro" $AdminDistro
            if (-not (Test-Path "$D\ext4.vhdx")) { Native "wsl.exe" @("--import", $AdminDistro, $D, $Rootfs, "--version", "2") } else { "already imported" }
            if (-not (Test-Path "$D\ext4.vhdx")) { throw "the import of $AdminDistro left no ext4.vhdx" }
        }
    }
    $Need = Need-Users
    $Passwords = @{}
    foreach ($U in $Need) {
        # A new password for an existing user breaks the Password tasks registered with the old one.
        $Users = @($AllVariants.Keys | Where-Object { ($AllVariants[$_].Account -replace '^\.\\', '') -eq $U })
        $Missing = @($Users | Where-Object { $Variants -notcontains $_ })
        if ((Get-LocalUser $U -ErrorAction SilentlyContinue) -and $Missing.Count -gt 0 -and -not $DryRun) {
            throw "$U exists and also runs $($Missing -join ', '): run -Phase cleanup first, or setup with all of $($Users -join ', ')"
        }
        $Passwords[$U] = New-Password
        Step "create the local non-administrator user $U (random password, kept nowhere)" {
            if (-not (Get-LocalUser $U -ErrorAction SilentlyContinue)) {
                New-LocalUser -Name $U -Password (ConvertTo-SecureString $Passwords[$U] -AsPlainText -Force) -PasswordNeverExpires `
                    -UserMayNotChangePassword -AccountNeverExpires -Description "Ragon SC1 probe (temporary)" -ErrorAction Stop | Out-Null
                $Sid = Sid-Of $U
                if (-not $Sid) { throw "created $U but cannot resolve its SID" }
                Own "user" $U $Sid
            } else {
                # Assert-NoCollisions let it through only because the ledger lists it with this SID.
                Set-LocalUser $U -Password (ConvertTo-SecureString $Passwords[$U] -AsPlainText -Force) -ErrorAction Stop
            }
            Add-LocalGroupMember -SID "S-1-5-32-545" -Member $U -ErrorAction SilentlyContinue
            "member of: $((Get-LocalGroup | Where-Object { (Get-LocalGroupMember $_ -ErrorAction SilentlyContinue | Where-Object { $_.Name -like "*\$U" }) } | ForEach-Object Name) -join ', ')"
        }
        $Right = if ($U -eq $SvcUser) { "SeServiceLogonRight" } else { "SeBatchLogonRight" }
        Step "grant $U $Right" { Native $Host_ @("rights", "add", $U, $Right) }
    }
    foreach ($V in $Variants) {
        $Spec = $AllVariants[$V]
        $Dir = Join-Path $Base $V
        Step "write $Dir\payload.cmd ($Payload) and stop.cmd" {
            New-Item -ItemType Directory -Force $Dir | Out-Null
            Set-Content -Encoding Ascii (Join-Path $Dir "payload.cmd") (Payload-Text $V)
            if ($Payload -eq "wsl") { Set-Content -Encoding Ascii (Join-Path $Dir "stop.cmd") "@echo off`r`nwsl.exe --terminate SC1-$V"; }
            foreach ($F in @("identity.txt", "heartbeat.txt", "payload.log")) { Remove-Item (Join-Path $Dir $F) -ErrorAction SilentlyContinue }
        }
        $Exe = "`"$Host_`""
        if ($Spec.Kind -eq "service") {
            Step "create service RagonSc1-$V as $($Spec.Account), start on demand" {
                if (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue) { return "already there (listed in the ledger)" }
                Own "service" "RagonSc1-$V"
                $A = @("create", "RagonSc1-$V", "binPath=", "$Exe service $V", "start=", "demand", "obj=", $Spec.Account)
                if ($Spec.Account -notlike "NT SERVICE\*") { $A += @("password=", $Passwords[($Spec.Account -replace '^\.\\', '')]) }
                $R = Native "sc.exe" $A
                if (-not (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue)) { throw "sc create reported success but RagonSc1-$V does not exist" }
                Outcome $V "registered" "service"
                $R | Where-Object { $_ -notmatch "password" }
            }
        } else {
            Step "register task $TaskPath`RagonSc1-$V at startup as $($Spec.Account), logon $($Spec.Logon)" {
                Own "task" "RagonSc1-$V"
                $Action = New-ScheduledTaskAction -Execute $Host_ -Argument "run $V"
                $Trigger = New-ScheduledTaskTrigger -AtStartup
                $Settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries `
                    -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
                $Why = ""
                if ($Spec.Logon -eq "Password") {
                    Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -Action $Action -Trigger $Trigger -Settings $Settings `
                    -User $Spec.Account -Password $Passwords[$Spec.Account] -RunLevel Limited -Force -ErrorAction Stop | Out-Null
                } else {
                    $P = New-ScheduledTaskPrincipal -UserId $Spec.Account -LogonType $Spec.Logon -RunLevel Limited
                    try {
                        Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -Action $Action -Trigger $Trigger -Settings $Settings `
                    -Principal $P -Force -ErrorAction Stop | Out-Null
                    } catch {
                        $Why = "refused for this session: $($_.Exception.Message.Trim())"
                        $Why
                        $Why += " | " + (Register-AsSystem $V $Spec)
                    }
                }
                if (Get-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction SilentlyContinue) { Outcome $V "registered" "task" }
                else { Outcome $V "refused" ($Why -replace "\s+", " ") }
                Variant-State $V
            }
        }
        $Who = $Spec.Account -replace '^\.\\', ''
        Step "let $Who modify $Dir" { Native "icacls.exe" @($Dir, "/grant", "${Who}:(OI)(CI)M") }
    }
    $Passwords.Clear()
    Assert-Expected
}

# Over ssh the administrator's token cannot register an S4U or a virtual-account task (rehearsal
# 12-10: "Access is denied", "No mapping between account names and security IDs"); SYSTEM can
# register the virtual-account one. This registers the task from a short-lived SYSTEM task.
function Register-AsSystem([string]$V, $Spec) {
    $Script = Join-Path $Bin "register-$V.ps1"
    $Body = @"
`$ErrorActionPreference = 'Stop'
& { try {
    `$A = New-ScheduledTaskAction -Execute '$Host_' -Argument 'run $V'
    `$T = New-ScheduledTaskTrigger -AtStartup
    `$S = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
    `$P = New-ScheduledTaskPrincipal -UserId '$($Spec.Account)' -LogonType $($Spec.Logon) -RunLevel Limited
    `$R = Register-ScheduledTask -TaskPath '$TaskPath' -TaskName 'RagonSc1-$V' -Action `$A -Trigger `$T -Settings `$S -Principal `$P -Force
    if (`$R) { 'registered as SYSTEM' } else { 'refused as SYSTEM: Register-ScheduledTask returned nothing' }
} catch { "refused as SYSTEM: `$(`$_.Exception.Message)" } }
"@
    Set-Content -Encoding Ascii $Script ($Body + " | Set-Content -Encoding Ascii '$Script.out'")
    $HA = New-ScheduledTaskAction -Execute "powershell.exe" -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$Script`""
    $HP = New-ScheduledTaskPrincipal -UserId "S-1-5-18" -LogonType ServiceAccount -RunLevel Highest
    try {
        Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -Action $HA -Principal $HP -Force -ErrorAction Stop | Out-Null
        Start-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -ErrorAction Stop
        $Until = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $Until -and -not (Test-Path "$Script.out")) { Start-Sleep 2 }
        Start-Sleep 1
        if (Test-Path "$Script.out") { (Get-Content "$Script.out") -join " " } else { "refused as SYSTEM: no result within 60 s" }
    } finally {
        Unregister-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -Confirm:$false -ErrorAction SilentlyContinue
        Remove-Item $Script, "$Script.out" -ErrorAction SilentlyContinue
    }
}

function Phase-Start {
    Say "signed in: $(Signed-In)"
    if ($Payload -eq "wsl") { Step "one-shot start of $AdminDistro from this (administrator) session" { Native "wsl.exe" @("-d", $AdminDistro, "--exec", "/bin/true") } }
    foreach ($V in $Variants) { Start-Variant $V }
    Assert-Expected
}

function Phase-Check {
    $Os = Get-CimInstance Win32_OperatingSystem
    Say "boot=$($Os.LastBootUpTime.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')) signed in: $(Signed-In)"
    Say "this session: user=$([Security.Principal.WindowsIdentity]::GetCurrent().Name) session=$((Get-Process -Id $PID).SessionId)"
    if ($Payload -eq "wsl" -and (Wsl-Ready)) { Say "administrator's view:"; Native "wsl.exe" @("--list", "--verbose") $true | ForEach-Object { "    $_" } }
    foreach ($V in $Variants) { Show-Variant $V; Confirm-Distro $V }
}

function Phase-Cycle {
    if ($Payload -ne "wsl") { throw "cycle needs -Payload wsl" }
    Step "wsl --shutdown as the administrator" { Native "wsl.exe" @("--shutdown") }
    Start-Sleep 30
    Phase-Check
    foreach ($V in $Variants) { Stop-Variant $V }
    Start-Sleep 5
    foreach ($V in $Variants) { Start-Variant $V }
    Assert-Expected
    Say "restarted; run -Phase check after 4 minutes (the payload's +180 s listing)"
}

function Phase-ArmBoot {
    foreach ($V in $Variants) {
        if ($AllVariants[$V].Kind -eq "service") { Step "service RagonSc1-$V to automatic start" { Native "sc.exe" @("config", "RagonSc1-$V", "start=", "auto") } }
        else { Say "task RagonSc1-$V triggers at startup already: $(Variant-State $V)" }
        Step "clear $V's evidence so the next check shows only the boot's" {
            foreach ($F in @("identity.txt", "heartbeat.txt", "payload.log")) { Remove-Item (Join-Path (Join-Path $Base $V) $F) -ErrorAction SilentlyContinue }
        }
    }
    Say "stop the running variants and restart the machine with nobody signed in; then -Phase afterboot"
}

# Cleanup removes only what the ledger lists, and verifies each item first (SID of a user, the host
# binary of a service or task, a profile's SID and folder name). A mismatch stops it (exit 1).
function Phase-Cleanup {
    if ((Ledger-Lines).Count -eq 0) { Say "ledger $Ledger is absent or empty: this tool owns nothing here, nothing removed"; return }
    if ($Payload -eq "wsl") {
        foreach ($V in $Variants) {
            $Dir = Join-Path $Base $V
            if (-not (Owned "distro" "SC1-$V") -or -not (Variant-Owned $V)) { continue }
            if (-not (Test-Path (Join-Path $Dir "distro\ext4.vhdx"))) { Disown "distro" "SC1-$V"; continue }
            if (-not (Variant-Verified $V)) { continue }
            if (-not (Distro-Verified $V)) { continue }
            Stop-Variant $V
            Step "unregister SC1-$V as its own account" {
                Set-Content -Encoding Ascii (Join-Path $Dir "payload.cmd") (Unregister-Text $V)
                Remove-Item (Join-Path $Dir "stop.cmd") -ErrorAction SilentlyContinue
                Remove-Item (Join-Path $Dir "payload.log") -ErrorAction SilentlyContinue
                Start-Variant $V
                $Until = (Get-Date).AddSeconds(120)
                while ((Get-Date) -lt $Until -and -not ((Get-Content (Join-Path $Dir "heartbeat.txt") -ErrorAction SilentlyContinue) -match "payload=exited")) { Start-Sleep 3 }
                $Log = @(Get-Content (Join-Path $Dir "payload.log") -ErrorAction SilentlyContinue)
                $Log
                if (-not ($Log -match "unregister exit 0")) { throw "SC1-$V was not unregistered (no 'unregister exit 0' in its log)" }
                Disown "distro" "SC1-$V"
            }
        }
        if (Owned "distro" $AdminDistro) {
            Step "unregister $AdminDistro" {
                if (Wsl-Ready) { Native "wsl.exe" @("--unregister", $AdminDistro) }
                if (@(Native "wsl.exe" @("--list", "--quiet") $true) -contains $AdminDistro) { throw "$AdminDistro is still registered" }
                Disown "distro" $AdminDistro
            }
        }
    }
    foreach ($V in $Variants) {
        $N = "RagonSc1-$V"
        Stop-Variant $V
        if (Owned "service" $N) {
            Step "delete service $N" {
                $S = Variant-Verified $V
                if ($S) { Native "sc.exe" @("delete", $N) | Out-Null }
                if (Get-Service $N -ErrorAction SilentlyContinue) { Say "service $N is marked for deletion (removed when its handles close)" }
                Disown "service" $N
            }
        }
        if (Owned "task" $N) {
            Step "unregister task $N" {
                $T = Variant-Verified $V
                if ($T) { Unregister-ScheduledTask -TaskPath $TaskPath -TaskName $N -Confirm:$false -ErrorAction Stop }
                Disown "task" $N
            }
        }
    }
    if (Owned "task" "RagonSc1-register") {
        Step "unregister task RagonSc1-register" {
            Unregister-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -Confirm:$false -ErrorAction SilentlyContinue
            Disown "task" "RagonSc1-register"
        }
    }
    if (Owned "taskfolder" $TaskPath) {
        Step "remove the task folder $TaskPath when empty (this tool created it)" {
            $Svc = New-Object -ComObject Schedule.Service; $Svc.Connect()
            try { $F = $Svc.GetFolder($TaskPath.TrimEnd('\')) } catch { Disown "taskfolder" $TaskPath; return "absent" }
            if ($F.GetTasks(1).Count -eq 0) { $Svc.GetFolder("\").DeleteFolder("RagonSc1", 0); Disown "taskfolder" $TaskPath; "removed" } else { "not empty: left" }
        }
    } else { Say "task folder $TaskPath is not in the ledger (this tool did not create it): left alone" }
    foreach ($U in @($SvcUser, $TaskUser)) {
        if (-not (Owned "user" $U)) { continue }
        $Want = Owned-Extra "user" $U
        if (-not (Get-LocalUser $U -ErrorAction SilentlyContinue)) { Disown "user" $U; continue }
        if ((Sid-Of $U) -ne $Want) { throw "local user $U has SID $(Sid-Of $U), the ledger has $Want: not ours, left alone" }
        foreach ($Right in @("SeServiceLogonRight", "SeBatchLogonRight")) { Step "remove $Right from $U" { Native $Host_ @("rights", "remove", $U, $Right) } }
        Step "delete the local user $U" { Remove-LocalUser $U -ErrorAction Stop; Own "profile" $Want $U; Disown "user" $U }
    }
    # Profiles by the SID of a user this tool deleted (the ledger's profile lines). The User Profile
    # Service can keep a hive loaded after its last process exits ("in use" until the next boot);
    # the line stays and a cleanup after the next boot removes it.
    foreach ($L in @(Ledger-Lines | Where-Object { $_ -like "profile|*" })) {
        $Parts = $L -split "\|", 3; $Sid = $Parts[1]; $Name = $Parts[2]
        $P = Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $Sid }
        if (-not $P) { Disown "profile" $Sid; continue }
        if ((Split-Path $P.LocalPath -Leaf) -notlike "$Name*") { throw "profile $($P.LocalPath) has the SID of $Name but another folder name: left alone" }
        Step "remove the profile $($P.LocalPath)" {
            if ($P.Loaded) { "still loaded (held by the User Profile Service); removed by a cleanup after the next boot" }
            else { $P | Remove-CimInstance -ErrorAction Stop; Disown "profile" $Sid; "removed $($P.LocalPath)" }
        }
    }
    if ((Owned "dir" $Base) -and (@(Ledger-Lines | Where-Object { $_ -like "distro|*" }).Count -gt 0)) {
        Say "$Base kept: a distribution is still listed in the ledger (run cleanup with -Payload wsl)"
    } elseif ((Owned "dir" $Base) -and @(Get-ChildItem $Base -Recurse -Filter ext4.vhdx -ErrorAction SilentlyContinue).Count -gt 0) {
        Say "$Base kept: an ext4.vhdx is still under it that the ledger does not list (an unfinished import); inspect it by hand"
    } elseif (Owned "dir" $Base) {
        Step "remove $Base" { if (Test-Path $Base) { Remove-Item -Recurse -Force $Base -ErrorAction Stop }; Disown "dir" $Base }
    }
}

function Parse-Utc([string]$T) {
    try { [DateTime]::ParseExact($T, "yyyy-MM-ddTHH:mm:ssZ", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal) } catch { $null }
}

# The verdict per variant is computed here from the evidence written AFTER this boot: a fresh
# identity (with its session), a fresh heartbeat, and at least two distro-alive lines whose
# timestamps follow the boot and whose distro uptime increases. Anything else is FAIL, with the reason.
function Phase-AfterBoot {
    Phase-Check
    $Boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime()
    $Now = (Get-Date).ToUniversalTime()
    foreach ($V in $Variants) {
        $Dir = Join-Path $Base $V
        $Why = @(); $Who = "none"; $Sess = "none"; $Up = @()
        $IdFile = Join-Path $Dir "identity.txt"
        if (Test-Path $IdFile) {
            $Id = @{}; foreach ($L in (Get-Content $IdFile)) { if ($L -match "^(\w+)=(.*)$") { $Id[$Matches[1]] = $Matches[2] } }
            $T = Parse-Utc $Id["time"]
            if (-not $T -or $T -le $Boot) { $Why += "identity.txt not written after this boot" } else { $Who = $Id["user"]; $Sess = $Id["session"] }
            $WantSid = Sid-Of $AllVariants[$V].Account
            if (-not $WantSid) { $Why += "cannot resolve the SID of $($AllVariants[$V].Account)" }
            elseif ($Id["sid"] -ne $WantSid) { $Why += "identity SID $($Id['sid']) is not the variant account's ($WantSid)" }
            if ($Id["session"] -ne "0") { $Why += "session $($Id['session']) is not the noninteractive session 0" }
            if ($Id["interactive"] -ne "False") { $Why += "the host reports interactive=$($Id['interactive'])" }
            if ($Id["admin"] -ne "False") { $Why += "the host reports admin=$($Id['admin'])" }
            if ($T) {
                # Unattended: no interactive or remote logon session may exist between this boot and the host's identity.
                $Seen = @(Get-CimInstance Win32_LogonSession | Where-Object { $_.LogonType -in 2, 10, 11 -and $_.StartTime -and $_.StartTime.ToUniversalTime() -ge $Boot -and $_.StartTime.ToUniversalTime() -le $T.AddSeconds(5) })
                if ($Seen.Count -gt 0) { $Why += "an interactive logon session existed between boot and the host's start (not unattended)" }
            }
        } else { $Why += "no identity.txt" }
        $HbFile = Join-Path $Dir "heartbeat.txt"
        $Hb = if (Test-Path $HbFile) { Parse-Utc (((Get-Content $HbFile -TotalCount 1) -split " ")[0]) } else { $null }
        if (-not $Hb -or $Hb -le $Boot) { $Why += "no heartbeat after this boot" }
        elseif (($Now - $Hb).TotalSeconds -gt 60) { $Why += "heartbeat older than 60 s (the host stopped)" }
        $LogFile = Join-Path $Dir "payload.log"
        if (Test-Path $LogFile) {
            foreach ($L in (Get-Content $LogFile)) {
                if ($L -match '^(\S+) \[[^\]]+\] distro-alive uptime_s=([\d.]+)') {
                    $Lt = Parse-Utc $Matches[1]
                    if ($Lt -and $Lt -gt $Boot) { $Up += [double]$Matches[2] }
                }
            }
        }
        $Grows = $Up.Count -ge 2
        for ($i = 1; $i -lt $Up.Count; $i++) { if ($Up[$i] -le $Up[$i - 1]) { $Grows = $false } }
        if (-not $Grows) { $Why += "fewer than 2 distro-alive lines after this boot, or the distro uptime does not increase (lines after boot: $($Up.Count))" }
        if ($Why.Count -eq 0) { Say "VERDICT $V PASS user=$Who session=$Sess boot=$($Boot.ToString('HH:mm:ssZ')) distro-alive-after-boot=$($Up.Count) distro_uptime_s=$($Up[0])..$($Up[-1])" }
        else { Say "VERDICT $V FAIL $($Why -join '; ')" }
    }
}

if ($Phase -ne "snapshot") { Require-Admin }
try {
    switch ($Phase) {
        "snapshot" { Phase-Snapshot }
        "enable" { Phase-Enable }
        "setup" { Phase-Setup }
        "start" { Phase-Start }
        "check" { Phase-Check }
        "cycle" { Phase-Cycle }
        "arm-boot" { Phase-ArmBoot }
        "afterboot" { Phase-AfterBoot }
        "cleanup" { Phase-Cleanup }
        "disable" { Phase-Disable }
    }
} catch {
    Say "FAILED phase $Phase : $($_.Exception.Message)"
    exit 1
}
