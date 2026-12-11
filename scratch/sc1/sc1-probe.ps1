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
. (Join-Path $PSScriptRoot 'sc1-guards.ps1')
. (Join-Path $PSScriptRoot 'sc1-distro.ps1')
if (-not [Environment]::Is64BitProcess) { throw 'run in 64-bit PowerShell' }
$Protected = [Environment]::GetFolderPath('ProgramFiles')
$Base = Join-Path $Protected 'RagonSc1'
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
$Ledger = Join-Path $Protected 'RagonSc1-ledger.txt'
$Csc = Join-Path $env:SystemRoot "Microsoft.NET\Framework64\v4.0.30319\csc.exe"

# kind: service or task; account: the identity; logon: for tasks, Password, S4U or ServiceAccount.
$AllVariants = [ordered]@{
    "svc-virtual"  = @{ Kind = "service"; Account = "NT SERVICE\RagonSc1-svc-virtual"; Logon = "" }
    "svc-user"     = @{ Kind = "service"; Account = ".\$SvcUser"; Logon = "" }
    "task-svc"     = @{ Kind = "task"; Account = $SvcUser; Logon = "Password" }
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
    $Result = Invoke-BoundedNative $File $Arguments
    if ($Result.Code -ne 0 -and -not $AllowFail) { throw "$(Split-Path $File -Leaf) exited $($Result.Code)" }
    @($Result.Lines) + @("(exit $($Result.Code))")
}

# The ledger: one "kind|id|extra" line per resource this tool created. Cleanup touches nothing else.
function Save-Ledger([string[]]$Lines) {
    if (-not $Lines.Count) { [IO.File]::Delete($Ledger); return }
    if ($Lines.Count -gt 256 -or ($Lines -join "`r`n").Length -gt 16000) { throw 'ledger exceeds limit' }
    $Tmp = "$Ledger.$([Guid]::NewGuid().ToString('N')).tmp"
    $Stream = [IO.File]::Open($Tmp, 'CreateNew', 'Write', 'None')
    try {
        try {
            $Bytes = [Text.Encoding]::UTF8.GetBytes(($Lines -join "`r`n") + "`r`n")
            $Stream.Write($Bytes, 0, $Bytes.Length); $Stream.Flush($true)
        } finally { $Stream.Dispose() }
        if ([IO.File]::Exists($Ledger)) { [IO.File]::Replace($Tmp, $Ledger, [NullString]::Value) }
        else { [IO.File]::Move($Tmp, $Ledger) }
    } finally { [IO.File]::Delete($Tmp) }
}
function Own([string]$Kind, [string]$Id, [string]$Extra = "") {
    if (-not (Owned $Kind $Id)) { Save-Ledger (@(Ledger-Lines) + "$Kind|$Id|$Extra") }
}
function Ledger-Lines { if (Test-Path $Ledger) { @(Read-Lines $Ledger 16384 | Where-Object { $_ }) } else { @() } }
function Owned([string]$Kind, [string]$Id) { [bool](@(Ledger-Lines | Where-Object { $_ -like "$Kind|$Id|*" }).Count) }
function Owned-Extra([string]$Kind, [string]$Id) {
    $L = @(Ledger-Lines | Where-Object { $_ -like "$Kind|$Id|*" } | Select-Object -First 1)
    if ($L.Count) { ($L[0] -split "\|", 3)[2] } else { "" }
}
function Disown([string]$Kind, [string]$Id) {
    $Keep = @(Ledger-Lines | Where-Object { $_ -notlike "$Kind|$Id|*" })
    Save-Ledger $Keep
}

$script:Unexpected = @()
function Outcome([string]$V, [string]$What, [string]$Detail) {
    Say "OUTCOME $V $What $Detail"
    if (-not $DryRun -and (Test-Path $Base)) {
        $Path = Join-Path $Base "outcomes.txt"
        if ($Detail.Length -gt 2048 -or ((Test-Path $Path) -and (Get-Item $Path).Length -gt 62500)) { throw 'outcome history exceeds limit' }
        Add-Content -Encoding Ascii $Path "$V $What $Detail"
    }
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
    $Out = @(Native "wsl.exe" @("--status") $true)
    return ($Out[-1] -eq "(exit 0)")
}

function Sid-Of([string]$Account) {
    if ($Account -match '^S-1-(\d+-)+\d+$') { return $Account }
    if ($Account -notlike '*\*' -or $Account.StartsWith('.\')) { $Account = "$env:COMPUTERNAME\" + ($Account -replace '^\.\\', '') }
    try { (New-Object Security.Principal.NTAccount($Account)).Translate([Security.Principal.SecurityIdentifier]).Value } catch { "" }
}

function Signed-In {
    (Invoke-BoundedNative 'query.exe' @('user') 16384).Lines -join ' / '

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
        "wsl.exe --import $D `"$Dir`" `"$Rootfs`" --version 2", "echo import exit %errorlevel%", 'if not "%errorlevel%"=="0" exit /b 1', ":imported",
        (Distro-Command $V 'Verify'), 'if not "%errorlevel%"=="0" exit /b 1',
        "echo === one-shot start, the supervisor's arguments", "wsl.exe -d $D --exec /bin/true", "echo one-shot exit %errorlevel%", 'if not "%errorlevel%"=="0" exit /b 1',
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

function Distro-Command([string]$V, [string]$Op) {
    $Dir = Split-Path (Distro-Path $V)
    $Sid = Variant-Sid $V
    $Cmd = "powershell.exe -NoProfile -File `"$Bin\sc1-distro.ps1`" -Operation $Op -Name SC1-$V -Directory `"$Dir`" -Sid $Sid"
    if ($Op -in 'Unregister','Terminate') {
        $Reg = ((Owned-Extra 'distro' "SC1-$V") -split '\|')[-1]
        if ($Reg -notmatch '^\{[0-9a-f-]{36}\}$') { throw "missing recorded registration" }
        $Cmd += " -Registration $Reg"
    }
    $Cmd
}
function Unregister-Text([string]$V) {
    @("@echo off", (Distro-Command $V 'Unregister'), 'if not "%errorlevel%"=="0" exit /b 1', 'echo unregister exit 0') -join "`r`n"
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
function Variant-Sid([string]$V) {
    $Account = $AllVariants[$V].Account
    $Sid = Sid-Of $Account
    if (-not $Sid) { throw "unresolved variant account" }
    if ($Account -notlike 'NT SERVICE\*' -and (Owned-Extra 'user' ($Account -replace '^\.\\','')) -ne $Sid) { throw "variant account SID changed" }
    $Sid
}
function Variant-Verified([string]$V) {
    $Spec = $AllVariants[$V]; $N = Variant-Name $V
    if ($Spec.Kind -eq "service") {
        $S = Get-CimInstance Win32_Service -Filter "Name='$N'" -ErrorAction Stop
        if (-not $S) { return $false }
        if ($S.PathName -cne "`"$Host_`" service $V") { throw "foreign service command" }
        if ((Sid-Of $S.StartName) -ne (Variant-Sid $V)) { throw "foreign service principal" }
        return $true
    }
    $T = Task-Object $N
    if (-not $T) { return $false }
    $Triggers = @($T.Triggers)
    if ($Triggers.Count -ne 1 -or $Triggers[0].CimClass.CimClassName -ne 'MSFT_TaskBootTrigger' -or -not $Triggers[0].Enabled -or -not $T.Settings.Enabled) { throw "foreign or disabled startup trigger" }
    Assert-TaskAction $T $Host_ "run $V" (Variant-Sid $V) $Spec.Logon 'Limited'
    return $true
}
# A distribution is the tool's only after its own account imported it: the install path exists
# with its ext4.vhdx, and the account's log shows the import (or the vhdx was already ours).
function Distro-Path([string]$V) { Join-Path (Join-Path (Join-Path $Base $V) "distro") "ext4.vhdx" }
function Distro-AsAccount([string]$V) {
    $IdFile = Join-Path (Join-Path $Base $V) "identity.txt"
    if (-not (Test-Path $IdFile)) { return $false }
    $U = (@(Read-Lines $IdFile | Where-Object { $_ -like "user=*" }) | Select-Object -First 1) -replace "^user=", ""
    [bool]($U -and ((Norm-Account $U) -eq (Norm-Account $AllVariants[$V].Account)))
}
function Confirm-Distro([string]$V) {
    if ($Payload -ne "wsl" -or $DryRun -or -not (Variant-Owned $V)) { return }
    if (-not (Variant-Verified $V)) { throw "distribution host unavailable" }
    $Vhdx = Distro-Path $V
    $Log = Join-Path (Join-Path $Base $V) "payload.log"
    $Imported = (Test-Path $Vhdx) -and (Distro-AsAccount $V) -and (Test-Path $Log) -and [bool](@(Read-Lines $Log) -match '^\S+ \[out\] import exit 0$')
    if ($Imported) {
        $Reg = Find-Registration (Variant-Sid $V) "SC1-$V" (Split-Path $Vhdx)
        if (-not $Reg) { throw "successful import has no matching registration" }
        Own "distro" "SC1-$V" "$Vhdx|$Reg"
        if (-not (Distro-Verified $V)) { throw "unable to bind stop command to registration" }
        $Stop = Join-Path (Join-Path $Base $V) 'stop.cmd'
        if (-not [IO.File]::Exists($Stop)) {
            New-Item -ItemType File -Path $Stop -Value ("@echo off`r`n" + (Distro-Command $V 'Terminate')) -ErrorAction Stop | Out-Null
        }
    }
}
function Distro-Verified([string]$V) {
    if (-not (Owned "distro" "SC1-$V")) { return $false }
    $Vhdx = Distro-Path $V
    Assert-InstallPath (Split-Path $Vhdx)
    $Reg = Find-Registration (Variant-Sid $V) "SC1-$V" (Split-Path $Vhdx)
    if (-not $Reg -or (Owned-Extra "distro" "SC1-$V") -ne "$Vhdx|$Reg" -or -not (Test-Path $Vhdx)) {
        throw "distribution ownership changed or unavailable"
    }
    $true
}
# Starts one variant and checks the host really came up (a fresh identity.txt): the outcome is
# recorded either way. A failure of a MayRefuse variant is an answer; any other one stops the phase
# (Assert-Expected, at the end of the phase).
function Start-Variant([string]$V) {
    if (-not $DryRun -and (-not (Variant-Owned $V) -or -not (Variant-Verified $V))) {
        if (-not (Owned 'refusal' $V) -or -not $AllVariants[$V].MayRefuse) { throw "missing owned registration" }
        Outcome $V "start-skipped" "recorded registration refusal"; return
    }
    $Since = Get-Date
    try {
        if ($AllVariants[$V].Kind -eq "service") { Step "start service RagonSc1-$V" { Start-Service "RagonSc1-$V"; Variant-State $V } }
        else { Step "start task RagonSc1-$V" { Start-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction Stop; Start-Sleep 3; Variant-State $V } }
        if ($DryRun) { return }
        $Id = Join-Path (Join-Path $Base $V) "identity.txt"
        $Until = (Get-Date).AddSeconds(30)
        while ((Get-Date) -lt $Until -and -not ((Test-Path $Id) -and (Get-Item $Id).LastWriteTime -ge $Since)) { Start-Sleep 2 }
        if ((Test-Path $Id) -and (Get-Item $Id).LastWriteTime -ge $Since) { Outcome $V "started" (Variant-State $V); Confirm-Distro $V }
        else { throw "no fresh identity.txt within 30 s: $(Variant-State $V)" }
    } catch { Outcome $V "failed" $_.Exception.Message; throw }
}

function Assert-Expected {
    if ($script:Unexpected.Count -gt 0) { throw "unexpected outcomes (not a recorded refusal of a MayRefuse variant): $($script:Unexpected -join '; ')" }
}

function Stop-Variant([string]$V) {
    if (-not (Variant-Owned $V)) { return }
    if (-not (Variant-Verified $V)) { return }
    if ($AllVariants[$V].Kind -eq "service") {
        Step "stop service RagonSc1-$V" { Stop-Service "RagonSc1-$V" -ErrorAction Stop }
    } else {
        Step "stop task RagonSc1-$V" {
            Stop-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction Stop


        }
    }
}

function Show-Variant([string]$V) {
    $Dir = Join-Path $Base $V
    Say "--- $V : $(Variant-State $V)"
    $Id = Join-Path $Dir "identity.txt"
    if (Test-Path $Id) { (Read-Lines $Id) | ForEach-Object { "    identity $_" } } else { "    identity: none (the host never started)" }
    $Hb = Join-Path $Dir "heartbeat.txt"
    if (Test-Path $Hb) {
        $Age = [int]((Get-Date) - (Get-Item $Hb).LastWriteTime).TotalSeconds
        "    heartbeat age_s=$Age $((Read-Lines $Hb) -join ' ')"
    }
    $Log = Join-Path $Dir "payload.log"
    if (Test-Path $Log) {
        $All = @(Read-Lines $Log)
        "    payload.log lines=$($All.Count), first 40 and last 8:"
        $All | Select-Object -First 40 | ForEach-Object { "      $_" }
        if ($All.Count -gt 48) { "      ..."; $All | Select-Object -Last 8 | ForEach-Object { "      $_" } }
    }
}

function Phase-Snapshot {
    Get-CimInstance Win32_Service | Limit-Inventory | Sort-Object Name | ForEach-Object { "service $($_.Name) $($_.State) $($_.StartMode) $($_.StartName)" }
    Get-ScheduledTask | Limit-Inventory | Sort-Object TaskPath, TaskName | ForEach-Object { "task $($_.TaskPath)$($_.TaskName) $($_.State)" }
    Get-LocalUser | Limit-Inventory | Sort-Object Name | ForEach-Object { "user $($_.Name) $($_.Enabled)" }
    Get-CimInstance Win32_UserProfile | Limit-Inventory | Sort-Object LocalPath | ForEach-Object { "profile $($_.LocalPath)" }
    Get-WindowsOptionalFeature -Online | Limit-Inventory | Where-Object { $_.FeatureName -match "VirtualMachinePlatform|Subsystem-Linux|HypervisorPlatform" } |
        Sort-Object FeatureName | ForEach-Object { "feature $($_.FeatureName) $($_.State)" }
    "path $Base exists=$(Test-Path $Base)"
    # An exclusive, unpredictable folder (New-Item fails when it exists); only it is removed.
    $TmpDir = Join-Path $Protected ("sc1-secpol-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $TmpDir -ErrorAction Stop | Out-Null
    try {
        $Tmp = Join-Path $TmpDir "secpol.inf"
        $Export = Invoke-BoundedNative 'secedit.exe' @('/export','/cfg',$Tmp,'/areas','USER_RIGHTS','/quiet')
        if ($Export.Code -ne 0 -or -not (Test-Path $Tmp)) { throw "secedit /export failed (exit $($Export.Code)): no user-rights listing" }
        Read-Lines $Tmp | Where-Object { $_ -match "^(SeServiceLogonRight|SeBatchLogonRight)" } | ForEach-Object { "right $_" }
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
    if ((Test-Path $Ledger) -or (Test-Path $Base) -or (Probe-TaskFolder (Scheduler))) { throw "existing probe resources: inspect or clean up before setup" }
    foreach ($U in (Need-Users)) {
        $E = Get-CimInstance Win32_UserAccount -Filter "LocalAccount=True AND Name='$U'" -ErrorAction Stop
        if ($E) { $P += "local user $U exists" }
    }
    $Names = @(); foreach ($V in $Variants) { $Names += @{ Kind = $AllVariants[$V].Kind; Name = "RagonSc1-$V" } }

    foreach ($N in $Names) {
        if ($N.Kind -eq "service") { $Found = Get-CimInstance Win32_Service -Filter "Name='$($N.Name)'" -ErrorAction Stop }
        else { $Found = Task-Object $N.Name }
        if ($Found) { $P += "$($N.Kind) $($N.Name) exists" }
    }
    if ($Payload -eq "wsl" -and (Wsl-Ready) -and -not (Owned "distro" $AdminDistro) -and
        (@(Native "wsl.exe" @("--list", "--quiet")) -contains $AdminDistro)) { $P += "distribution $AdminDistro exists and the ledger does not list it" }
    if ($P.Count -gt 0) { throw "refusing to set up over resources this tool did not create: $($P -join '; ')" }
}

function Phase-Setup {
    Assert-NoCollisions
    if ($Payload -eq "wsl") {
        $Features = Get-WindowsOptionalFeature -Online | Where-Object { $_.FeatureName -match "^(VirtualMachinePlatform|Microsoft-Windows-Subsystem-Linux)$" }
        if (@($Features).Count -ne 2 -or @($Features | Where-Object { $_.State -ne "Enabled" }).Count -gt 0) { throw "WSL's Windows features are not enabled: run -Phase enable and restart first" }
        if (-not (Wsl-Ready)) { Step "install the WSL package (wsl --update)" { Native "wsl.exe" @("--update") } }
        if (-not $DryRun -and -not (Wsl-Ready)) { throw "wsl.exe still reports a failed status after the package install: stopping before anything is created" }
        Step "record the WSL version" { Native "wsl.exe" @("--version") }
    }
    Step "create the probe directories" {
        New-Item -ItemType Directory -Path $Base -ErrorAction Stop | Out-Null
        Own "dir" $Base
        New-Item -ItemType Directory -Path $Bin -ErrorAction Stop | Out-Null
        foreach ($File in 'sc1-distro.ps1','sc1-guards.ps1') { Copy-Item (Join-Path $PSScriptRoot $File) $Bin }
    }
    Step "create the task folder" { Ensure-TaskFolder (Scheduler) }
    Step "build $Host_ with the .NET Framework's csc" {
        if (Get-Process sc1-host -ErrorAction SilentlyContinue) { throw "a probe host is already running" }
        Copy-Item (Join-Path $PSScriptRoot "sc1-host.cs") (Join-Path $Bin "sc1-host.cs") -Force
        Native $Csc @("/nologo", "/target:exe", "/optimize", "/out:$Host_", "/r:System.ServiceProcess.dll", (Join-Path $Bin "sc1-host.cs"))
        if (-not (Test-Path $Host_)) { throw "csc reported success but $Host_ is missing" }
    }
    if ($Payload -eq "wsl") {
        Step "download $RootfsName and check its sha256" {
            Fetch-Rootfs
            "sha256 ok"
        }
        Step "import $AdminDistro as the administrator (the installer's route, SC3)" {
            $D = Join-Path $Base "admin-distro"
            $Me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            if (Find-Registration $Me $AdminDistro $D) { throw "administrator distribution exists" }
            Native "wsl.exe" @("--import", $AdminDistro, $D, $Rootfs, "--version", "2")
            $Reg = Find-Registration $Me $AdminDistro $D
            if (-not $Reg -or -not (Test-Path "$D\ext4.vhdx")) { throw "administrator import unverified" }
            Own "distro" $AdminDistro "$Me|$Reg"
        }
    }
    $Need = Need-Users
    $Passwords = @{}
    foreach ($U in $Need) {

        $Passwords[$U] = New-Password
        Step "create the local non-administrator user $U (random password, kept nowhere)" {
            New-LocalUser -Name $U -Password (ConvertTo-SecureString $Passwords[$U] -AsPlainText -Force) -PasswordNeverExpires `
                    -UserMayNotChangePassword -AccountNeverExpires -Description "Ragon SC1 probe (temporary)" -ErrorAction Stop | Out-Null
            $Sid = Sid-Of $U
            if (-not $Sid) { throw "created $U but cannot resolve its SID" }
            Own "user" $U $Sid
            $Members = @(Get-LocalGroupMember -SID 'S-1-5-32-545' -ErrorAction Stop | Limit-Inventory)
            if ($Members.SID.Value -notcontains $Sid) { Add-LocalGroupMember -SID 'S-1-5-32-545' -Member (Get-LocalUser -SID $Sid) -ErrorAction Stop }

        }
        $Right = if ($U -eq $SvcUser) { "SeServiceLogonRight" } else { "SeBatchLogonRight" }
        if ($U -eq $SvcUser -and $Variants -contains 'task-svc') { Step "grant startup task logon" { Native $Host_ @('rights','add',(Owned-Extra 'user' $U),'SeBatchLogonRight') } }
        Step "grant $U $Right" { Native $Host_ @("rights", "add", (Owned-Extra "user" $U), $Right) }
    }
    foreach ($V in $Variants) {
        $Spec = $AllVariants[$V]
        $Dir = Join-Path $Base $V
        $Exe = "`"$Host_`""
        if ($Spec.Kind -eq "service") {
            Step "create service RagonSc1-$V as $($Spec.Account), start on demand" {
                $Config = @{Name="RagonSc1-$V"; DisplayName="RagonSc1-$V"; PathName="$Exe service $V";
                            ServiceType=[byte]16; ErrorControl=[byte]1; StartMode='Manual'; StartName=$Spec.Account}
                if ($Spec.Account -notlike 'NT SERVICE\*') { $Config.StartPassword = $Passwords[($Spec.Account -replace '^\.\\', '')] }
                $Result = Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments $Config -ErrorAction Stop
                if ($Result.ReturnValue -ne 0) { throw "service creation refused ($($Result.ReturnValue))" }
                if (-not (Variant-Verified $V)) { throw "created service unverified" }
                Own "service" "RagonSc1-$V"
                Outcome $V "registered" "service"
            }
        } else {
            Step "register task $TaskPath`RagonSc1-$V at startup as $($Spec.Account), logon $($Spec.Logon)" {
                $Action = New-ScheduledTaskAction -Execute $Host_ -Argument "run $V"
                $Trigger = New-ScheduledTaskTrigger -AtStartup
                $Settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries `
                    -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
                $Why = ""
                $P = New-ScheduledTaskPrincipal -UserId $Spec.Account -LogonType $Spec.Logon -RunLevel Limited
                $Def = New-ScheduledTask -Action $Action -Trigger $Trigger -Settings $Settings -Principal $P
                $LogonTypes = @{Password=1; S4U=2; ServiceAccount=5}
                try { Register-Exclusive $Def "RagonSc1-$V" $Spec.Account $Passwords[$Spec.Account] $LogonTypes[$Spec.Logon] }
                catch {
                    if (-not $Spec.MayRefuse -or -not (Expected-Refusal $_)) { throw }
                    $Why = Register-AsSystem $V $Spec
                }
                if ($Why) { Own 'refusal' $V; Outcome $V "refused" $Why }
                elseif (Variant-Verified $V) { Own "task" "RagonSc1-$V"; Outcome $V "registered" "task" }
                else { throw "no task after successful registration" }
                Variant-State $V
            }
        }
        Step "write $Dir\payload.cmd ($Payload) and prepare evidence files" {
            New-Item -ItemType Directory -Path $Dir -ErrorAction Stop | Out-Null
            Set-Content -Encoding Ascii (Join-Path $Dir "payload.cmd") (Payload-Text $V)
            foreach ($F in 'identity.txt','heartbeat.txt','payload.log') { New-Item -ItemType File -Path (Join-Path $Dir $F) -ErrorAction Stop | Out-Null }
        }
        $Who = $Spec.Account -replace '^\.\\', ''
        Step "allow evidence writes only to precreated files" {
            foreach ($F in 'identity.txt','heartbeat.txt','payload.log') { Native 'icacls.exe' @((Join-Path $Dir $F), '/grant', "${Who}:(W)") }
            if ($Payload -eq 'wsl') {
                $Install = Join-Path $Dir 'distro'
                New-Item -ItemType Directory -Path $Install -ErrorAction Stop | Out-Null
                Native 'icacls.exe' @($Install, '/grant', "${Who}:(OI)(CI)M")
            }
        }
    }
    $Passwords.Clear()
    Assert-Expected
}

# Over ssh the administrator's token cannot register an S4U or a virtual-account task (rehearsal
# 12-10: "Access is denied", "No mapping between account names and security IDs"); SYSTEM can
# register the virtual-account one. This registers the task from a short-lived SYSTEM task.
function Register-AsSystem([string]$V, $Spec) {
    $N = 'RagonSc1-register-' + [Guid]::NewGuid().ToString('N')
    $Script = Join-Path $Bin "$N.ps1"
    $Body = @"
`$ErrorActionPreference = 'Stop'
. '$Bin\sc1-guards.ps1'
`$TaskPath = '$TaskPath'
`$A = New-ScheduledTaskAction -Execute '$Host_' -Argument 'run $V'
`$T = New-ScheduledTaskTrigger -AtStartup
`$S = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
`$P = New-ScheduledTaskPrincipal -UserId '$($Spec.Account)' -LogonType $($Spec.Logon) -RunLevel Limited
`$Def = New-ScheduledTask -Action `$A -Trigger `$T -Settings `$S -Principal `$P
try {
    Register-Exclusive `$Def 'RagonSc1-$V' '$($Spec.Account)' `$null $(@{S4U=2;ServiceAccount=5}[$Spec.Logon])
    'created' | Set-Content -Encoding Ascii '$Script.out'
} catch {
    if (Expected-Refusal `$_) { 'refused' | Set-Content -Encoding Ascii '$Script.out' }
    else { 'error' | Set-Content -Encoding Ascii '$Script.out' }
}
"@
    New-Item -ItemType File -Path $Script -Value $Body -ErrorAction Stop | Out-Null
    $Exe = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    $Args_ = "-NoProfile -File `"$Script`""
    $HA = New-ScheduledTaskAction -Execute $Exe -Argument $Args_
    $HP = New-ScheduledTaskPrincipal -UserId 'S-1-5-18' -LogonType ServiceAccount -RunLevel Highest
    $Created = $false
    try {
        Register-Exclusive (New-ScheduledTask -Action $HA -Principal $HP) $N 'S-1-5-18' $null 5
        $Created = $true
        Assert-TaskAction (Task-Object $N) $Exe $Args_ 'S-1-5-18' ServiceAccount Highest
        Start-ScheduledTask -TaskPath $TaskPath -TaskName $N -ErrorAction Stop
        $Until = (Get-Date).AddSeconds(60)
        while ((Get-Date) -lt $Until -and -not (Test-Path "$Script.out")) { Start-Sleep 2 }
        if (-not (Test-Path "$Script.out")) { throw "no result within 60 s" }
        $Result = @(Read-Lines "$Script.out" 64)
        if ($Result.Count -ne 1 -or $Result[0] -notin 'created','refused') { throw "invalid registration result" }
        if ($Result[0] -eq 'refused') { 'registration refused' }
    } finally {
        if ($Created) {
            Assert-TaskAction (Task-Object $N) $Exe $Args_ 'S-1-5-18' ServiceAccount Highest
            Unregister-ScheduledTask -TaskPath $TaskPath -TaskName $N -Confirm:$false -ErrorAction Stop
        }
        Remove-Item -LiteralPath $Script -ErrorAction Stop
        if (Test-Path "$Script.out") { Remove-Item -LiteralPath "$Script.out" -ErrorAction Stop }
    }
}

function Phase-Start {
    Say "signed in: $(Signed-In)"
    if ($Payload -eq "wsl") { Step "one-shot start of $AdminDistro from this (administrator) session" {
        $Parts = (Owned-Extra 'distro' $AdminDistro) -split '\|'
        if ($Parts.Count -ne 2) { throw "missing administrator registration" }
        & (Join-Path $Bin 'sc1-distro.ps1') -Operation Verify -Name $AdminDistro -Directory (Join-Path $Base 'admin-distro') -Sid $Parts[0] -Registration $Parts[1]
        Native "wsl.exe" @("-d", $AdminDistro, "--exec", "/bin/true") } }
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
        if (-not $DryRun -and (-not (Variant-Owned $V) -or -not (Variant-Verified $V))) {
            if (-not (Owned 'refusal' $V) -or -not $AllVariants[$V].MayRefuse) { throw "missing owned registration" }
            Outcome $V "arm-skipped" "recorded registration refusal"; continue
        }
        if ($AllVariants[$V].Kind -eq "service") { Step "service RagonSc1-$V to automatic start" { Native "sc.exe" @("config", "RagonSc1-$V", "start=", "auto") } }
        else { Say "task RagonSc1-$V triggers at startup already: $(Variant-State $V)" }
        Step "record boot arming for $V" {
            if (Owned 'armed' $V) { throw "variant already armed" }
            Own 'armed' $V ([DateTime]::UtcNow.Ticks)
        }
        Step "clear $V's evidence so the next check shows only the boot's" {
            foreach ($F in @("identity.txt", "heartbeat.txt", "payload.log")) { Clear-Content -LiteralPath (Join-Path (Join-Path $Base $V) $F) -ErrorAction Stop }
        }
    }
    Assert-Expected
    Say "stop the running variants and restart the machine with nobody signed in; then -Phase afterboot"
}

# Cleanup removes only what the ledger lists, and verifies each item first (SID of a user, the host
# binary of a service or task, a profile's SID and folder name). A mismatch stops it (exit 1).
function Phase-Cleanup {
    if (@(Ledger-Lines).Count -eq 0) { Say "ledger $Ledger is absent or empty: this tool owns nothing here, nothing removed"; return }
    foreach ($V in $AllVariants.Keys) {
        if ($Variants -notcontains $V -and (Variant-Owned $V)) { throw 'cleanup needs all ledger-owned variants' }
    }
    if ($Payload -eq "wsl") {
        foreach ($V in $Variants) {
            $Dir = Join-Path $Base $V
            if (-not (Owned "distro" "SC1-$V")) { Confirm-Distro $V }
            if (-not (Owned "distro" "SC1-$V") -or -not (Variant-Owned $V)) { continue }

            if (-not (Variant-Verified $V)) { throw "registered distribution host unavailable" }
            if (-not (Distro-Verified $V)) { continue }
            Stop-Variant $V
            Step "unregister SC1-$V as its own account" {
                Set-Content -Encoding Ascii (Join-Path $Dir "payload.cmd") (Unregister-Text $V)
                Remove-Item (Join-Path $Dir "stop.cmd") -ErrorAction Stop
                Clear-Content (Join-Path $Dir "payload.log") -ErrorAction Stop
                Clear-Content (Join-Path $Dir "heartbeat.txt") -ErrorAction Stop
                Start-Variant $V
                $Until = (Get-Date).AddSeconds(120)
                while ((Get-Date) -lt $Until -and -not ((Read-Lines (Join-Path $Dir "heartbeat.txt")) -match "payload=exited")) { Start-Sleep 3 }
                $Log = @(Read-Lines (Join-Path $Dir "payload.log"))
                $Log
                if (-not ($Log -match '^\S+ \[out\] unregister exit 0$')) { throw "SC1-$V was not unregistered (no 'unregister exit 0' in its log)" }
                if (Find-Registration (Variant-Sid $V) "SC1-$V" (Split-Path (Distro-Path $V))) { throw "distribution still registered" }
                Disown "distro" "SC1-$V"
            }
        }
        if (Owned "distro" $AdminDistro) {
            Step "unregister $AdminDistro" {
                $Parts = (Owned-Extra 'distro' $AdminDistro) -split '\|'
                & (Join-Path $Bin 'sc1-distro.ps1') -Operation Unregister -Name $AdminDistro -Directory (Join-Path $Base 'admin-distro') -Sid $Parts[0] -Registration $Parts[1]
                if (@(Native "wsl.exe" @("--list", "--quiet")) -contains $AdminDistro) { throw "$AdminDistro is still registered" }
                Disown "distro" $AdminDistro
            }
        }
    }
    if (@(Ledger-Lines | Where-Object { $_ -like 'distro|*' }).Count) { throw "unresolved distribution: keeping accounts, hosts and files" }
    if ((Owned 'dir' $Base) -and (Test-Path $Base)) {
        foreach ($V in $AllVariants.Keys) {
            $Install = Split-Path (Distro-Path $V)
            if ((Test-Path $Install) -and ((Get-Item -Force $Install).Attributes -band [IO.FileAttributes]::ReparsePoint -or
                @(Get-ChildItem -LiteralPath $Install -Force -ErrorAction Stop | Select-Object -First 1).Count)) {
                throw "unverified installation contents: keeping accounts and files"
            }
        }
    }
    foreach ($V in $Variants) {
        $N = "RagonSc1-$V"
        if (-not $DryRun -and (Owned 'refusal' $V)) { Disown 'refusal' $V }
        if (-not $DryRun -and (Owned 'armed' $V)) { Disown 'armed' $V }
        Stop-Variant $V
        if (Owned "service" $N) {
            Step "delete service $N" {
                $S = Variant-Verified $V
                if ($S) { Native "sc.exe" @("delete", $N) | Out-Null }
                if (Get-Service $N -ErrorAction SilentlyContinue) { Say "service $N is marked for deletion (removed when its handles close)" }
                if (Get-CimInstance Win32_Service -Filter "Name='$N'" -ErrorAction Stop) { throw "service deletion pending: retry cleanup" }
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

    if (Owned "taskfolder" $TaskPath) {
        Step "remove the task folder $TaskPath when empty (this tool created it)" {
            Remove-OwnedTaskFolder (Scheduler)
        }
    } else { Say "task folder $TaskPath is not in the ledger (this tool did not create it): left alone" }
    foreach ($U in @($SvcUser, $TaskUser)) {
        if (-not (Owned "user" $U)) { continue }
        $Want = Owned-Extra "user" $U
        if (-not (Get-CimInstance Win32_UserAccount -Filter "LocalAccount=True AND Name='$U'" -ErrorAction Stop)) {
            if (-not $DryRun -and (Owned 'profile' $Want)) { Disown 'user' $U; continue }
            throw "owned user unavailable"
        }
        if ((Sid-Of $U) -ne $Want) { throw "local user $U has SID $(Sid-Of $U), the ledger has ${Want}: not ours, left alone" }
        foreach ($Right in @("SeServiceLogonRight", "SeBatchLogonRight")) { Step "remove $Right from $U" { Native $Host_ @("rights", "remove", $Want, $Right) } }
        Step "delete the local user $U" { Own "profile" $Want $U; Remove-LocalUser -SID $Want -ErrorAction Stop; Disown "user" $U }
    }
    # Profiles by the SID of a user this tool deleted (the ledger's profile lines). The User Profile
    # Service can keep a hive loaded after its last process exits ("in use" until the next boot);
    # the line stays and a cleanup after the next boot removes it.
    foreach ($L in @(Ledger-Lines | Where-Object { $_ -like "profile|*" })) {
        $Parts = $L -split "\|", 3; $Sid = $Parts[1]; $Name = $Parts[2]
        $P = Get-CimInstance Win32_UserProfile | Where-Object { $_.SID -eq $Sid }
        if (-not $P) { Disown "profile" $Sid; continue }
        if ((Split-Path $P.LocalPath -Leaf) -ne $Name) { throw "profile $($P.LocalPath) has the SID of $Name but another folder name: left alone" }
        Step "remove the profile $($P.LocalPath)" {
            if ($P.Loaded) { "still loaded (held by the User Profile Service); removed by a cleanup after the next boot" }
            else { $P | Remove-CimInstance -ErrorAction Stop; Disown "profile" $Sid; "removed $($P.LocalPath)" }
        }
    }
    if (Owned "dir" $Base) {
        Step "remove $Base" {
            foreach ($V in $AllVariants.Keys) {
                $Dir = Join-Path $Base $V
                if (-not (Test-Path $Dir)) { continue }
                $Install = Join-Path $Dir 'distro'
                if ([IO.Directory]::Exists($Install)) { [IO.Directory]::Delete($Install, $false) }
                foreach ($F in 'identity.txt','heartbeat.txt','payload.log','payload.cmd','stop.cmd') { [IO.File]::Delete((Join-Path $Dir $F)) }
                [IO.Directory]::Delete($Dir, $false)
            }
            [IO.File]::Delete($Rootfs)
            [IO.File]::Delete((Join-Path $Base 'outcomes.txt'))
            $AdminDir = Join-Path $Base 'admin-distro'
            if ([IO.Directory]::Exists($AdminDir)) { [IO.Directory]::Delete($AdminDir, $false) }
            if ([IO.Directory]::Exists($Bin)) { [IO.Directory]::Delete($Bin, $true) }
            [IO.Directory]::Delete($Base, $false)
            Disown "dir" $Base
        }
    }
}

function Parse-Utc([string]$T) {
    try { [DateTime]::ParseExact($T, "yyyy-MM-ddTHH:mm:ssZ", [Globalization.CultureInfo]::InvariantCulture, [Globalization.DateTimeStyles]::AssumeUniversal -bor [Globalization.DateTimeStyles]::AdjustToUniversal) } catch { $null }
}

# The verdict per variant is computed here from the evidence written AFTER this boot: a fresh
# identity (with its session), a fresh heartbeat, and at least two distro-alive lines whose
# timestamps follow the boot and whose distro uptime increases. Anything else is FAIL, with the reason.
function Phase-AfterBoot {
    $Boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime()
    $Now = (Get-Date).ToUniversalTime()
    foreach ($V in $Variants) {
      try {
        Show-Variant $V
        Confirm-Distro $V
        $Dir = Join-Path $Base $V
        $Why = @(); if ($Payload -ne "wsl") { $Why += "stand-in only" }; $Who = "none"; $Sess = "none"; $Up = @(); $LastAlive = $null; $T = $null
        $IdFile = Join-Path $Dir "identity.txt"
        if (Test-Path $IdFile) {
            $Id = @{}; foreach ($L in (Read-Lines $IdFile)) { if ($L -match "^(\w+)=(.*)$") { if ($Id.ContainsKey($Matches[1])) { $Why += "duplicate identity field"; break }; $Id[$Matches[1]] = $Matches[2] } }
            $T = Parse-Utc $Id["time"]
            if (-not $T -or $T -le $Boot -or $T -gt $Now) { $Why += "identity.txt not written after this boot" } else { $Who = $Id["user"]; $Sess = $Id["session"] }
            if ($Id["variant"] -ne $V -or $Id["how"] -ne $AllVariants[$V].Kind) { $Why += "wrong variant" }
            if (-not $Who -or (Norm-Account $Who) -ne (Norm-Account $AllVariants[$V].Account)) { $Why += "wrong identity name" }
            $WantSid = Variant-Sid $V
            if (-not $WantSid) { $Why += "cannot resolve the SID of $($AllVariants[$V].Account)" }
            elseif ($Id["sid"] -ne $WantSid) { $Why += "identity SID $($Id['sid']) is not the variant account's ($WantSid)" }
            if ($Id["session"] -ne "0") { $Why += "session $($Id['session']) is not the noninteractive session 0" }
            if ($Id["interactive"] -ne "False") { $Why += "the host reports interactive=$($Id['interactive'])" }
            if ($Id["admin"] -ne "False") { $Why += "the host reports admin=$($Id['admin'])" }
            if ($T) {
                $Armed = Owned-Extra 'armed' $V
                if (-not $Armed -or [long]$Armed -ge $Boot.Ticks -or ($T - $Boot).TotalMinutes -gt 5) { throw "launch outside the armed boot window" }
                if ($AllVariants[$V].Kind -eq 'service' -and (Get-CimInstance Win32_Service -Filter "Name='RagonSc1-$V'" -ErrorAction Stop).StartMode -ne 'Auto') { throw "service not armed for automatic startup" }
                Boot-History $Boot $T $Now
            }
        } else { $Why += "no identity.txt" }
        $HbFile = Join-Path $Dir "heartbeat.txt"
        $Beat = if (Test-Path $HbFile) { @(Read-Lines $HbFile 1024) }
        $Hb = if ($Beat -and @($Beat).Count -eq 1 -and $Beat -match '^(\S+) uptime_s=\d+ payload=alive pid=\d+ stopped=False$') { Parse-Utc $Matches[1] }
        if (-not $Hb -or $Hb -le $Boot -or $Hb -gt $Now -or $Hb -lt $T) { $Why += "no heartbeat after this boot" }
        elseif (($Now - $Hb).TotalSeconds -gt 60) { $Why += "heartbeat older than 60 s (the host stopped)" }
        $LogFile = Join-Path $Dir "payload.log"
        if (Test-Path $LogFile) {
            foreach ($L in (Read-Lines $LogFile)) {
                if ($L -match '^\S+ \[host\] evidence limit exceeded$') { throw 'payload evidence exceeds limit' }
                if ($L -match '^(\S+) \[out\] distro-alive uptime_s=([0-9]{1,14}(?:\.[0-9]{1,3})?) kernel=\S+$') {
                    $Lt = Parse-Utc $Matches[1]
                    if ($Lt -and $Lt -gt $Boot -and $Lt -ge $T) {
                        if ($Lt -gt $Now -or ($LastAlive -and $Lt -le $LastAlive)) { $Why += "unordered or future distro sample"; break }
                        $LastAlive = $Lt; $Up += [double]$Matches[2]
                    }
                }
            }
        }
        $Grows = $Up.Count -ge 2
        for ($i = 1; $i -lt $Up.Count; $i++) { if ($Up[$i] -le $Up[$i - 1]) { $Grows = $false } }
        if (-not $LastAlive -or ($Now - $LastAlive).TotalSeconds -gt 60) { $Why += "no recent distro sample" }
        if (-not $Grows) { $Why += "fewer than 2 distro-alive lines after this boot, or the distro uptime does not increase (lines after boot: $($Up.Count))" }
        if ($Payload -eq 'wsl' -and (-not (Variant-Owned $V) -or -not (Variant-Verified $V) -or -not (Distro-Verified $V))) { $Why += 'unverified launch registration' }
        if ($Why.Count -eq 0) { Say "VERDICT $V PASS user=$Who session=$Sess boot=$($Boot.ToString('HH:mm:ssZ')) distro-alive-after-boot=$($Up.Count) distro_uptime_s=$($Up[0])..$($Up[-1])" }
        else { Say "VERDICT $V FAIL $($Why -join '; ')" }
      } catch { Say "VERDICT $V UNKNOWN $($_.Exception.Message -replace '[\r\n]+',' ')" }
    }
}

if ($Phase -ne "snapshot") { Require-Admin }
try {
    $Lock = [IO.FileStream]::new((Join-Path $Protected 'RagonSc1-phase.lock'), 'OpenOrCreate', 'ReadWrite', 'None', 1, 'DeleteOnClose')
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
} finally { if ($Lock) { $Lock.Dispose() } }
