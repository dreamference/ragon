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
$Csc = Join-Path $env:SystemRoot "Microsoft.NET\Framework64\v4.0.30319\csc.exe"

# kind: service or task; account: the identity; logon: for tasks, Password, S4U or ServiceAccount.
$AllVariants = [ordered]@{
    "svc-virtual"  = @{ Kind = "service"; Account = "NT SERVICE\RagonSc1-svc-virtual"; Logon = "" }
    "svc-user"     = @{ Kind = "service"; Account = ".\$SvcUser"; Logon = "" }
    "task-user"    = @{ Kind = "task"; Account = $TaskUser; Logon = "Password" }
    "task-s4u"     = @{ Kind = "task"; Account = $TaskUser; Logon = "S4U" }
    "task-virtual" = @{ Kind = "task"; Account = "NT SERVICE\RagonSc1-svc-virtual"; Logon = "ServiceAccount" }
}
# powershell -File passes "a,b" as one string: split it here.
$Variants = @($Variants | ForEach-Object { $_ -split "," } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($Variants.Count -eq 0) { $Variants = @($AllVariants.Keys) }
foreach ($V in $Variants) { if (-not $AllVariants.Contains($V)) { throw "unknown variant $V (one of $($AllVariants.Keys -join ', '))" } }

function Say([string]$Text) { Write-Output ("{0} {1}" -f (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ"), $Text) }

# Every change goes through here, so -DryRun prints the same steps and changes nothing.
function Step([string]$Text, [scriptblock]$Action) {
    if ($DryRun) { Say "WOULD $Text"; return }
    Say "DO $Text"
    try { $Out = & $Action; if ($null -ne $Out) { $Out | ForEach-Object { "    $_" } } }
    catch { Say "  FAILED: $($_.Exception.Message)" }
}

function Native([string]$File, [string[]]$Arguments) {
    $Prev = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $env:WSL_UTF8 = "1"
    $Out = & $File @Arguments 2>&1 | ForEach-Object { "$_" -replace "`0", "" } | Where-Object { $_.Trim() -ne "" }
    $Code = $LASTEXITCODE
    $ErrorActionPreference = $Prev
    @($Out) + @("(exit $Code)")
}

function Require-Admin {
    $Id = [Security.Principal.WindowsIdentity]::GetCurrent()
    if (-not ([Security.Principal.WindowsPrincipal]$Id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw "run elevated (an administrator's PowerShell)"
    }
}

function Wsl-Ready {
    if (-not (Get-Command wsl.exe -ErrorAction SilentlyContinue)) { return $false }
    $Out = Native "wsl.exe" @("--status")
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

function Start-Variant([string]$V) {
    if ($AllVariants[$V].Kind -eq "service") { Step "start service RagonSc1-$V" { Start-Service "RagonSc1-$V"; Variant-State $V } }
    else { Step "start task RagonSc1-$V" { Start-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V"; Start-Sleep 3; Variant-State $V } }
}

function Stop-Variant([string]$V) {
    if ($AllVariants[$V].Kind -eq "service") {
        Step "stop service RagonSc1-$V" { if (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue) { Stop-Service "RagonSc1-$V" -Force -ErrorAction SilentlyContinue } }
    } else {
        Step "stop task RagonSc1-$V" {
            if (Get-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -ErrorAction SilentlyContinue) { Stop-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" }
            # A stopped task's program is killed without running stop.cmd: run it here as well.
            Get-CimInstance Win32_Process -Filter "Name='sc1-host.exe'" | Where-Object { $_.CommandLine -like "* run $V" } |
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
    $Tmp = Join-Path $env:TEMP "sc1-secpol.inf"
    & secedit.exe /export /cfg $Tmp /areas USER_RIGHTS /quiet | Out-Null
    Get-Content $Tmp | Where-Object { $_ -match "^(SeServiceLogonRight|SeBatchLogonRight)" } | ForEach-Object { "right $_" }
    Remove-Item $Tmp -ErrorAction SilentlyContinue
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

function Phase-Setup {
    if ($Payload -eq "wsl") {
        $Features = Get-WindowsOptionalFeature -Online | Where-Object { $_.FeatureName -match "^(VirtualMachinePlatform|Microsoft-Windows-Subsystem-Linux)$" }
        if (@($Features | Where-Object { $_.State -ne "Enabled" }).Count -gt 0) { throw "WSL's Windows features are not enabled: run -Phase enable and restart first" }
        if (-not (Wsl-Ready)) { Step "install the WSL package (wsl --update)" { Native "wsl.exe" @("--update") } }
        Step "record the WSL version" { Native "wsl.exe" @("--version") }
    }
    Step "create $Bin" { New-Item -ItemType Directory -Force $Bin | Out-Null }
    Step "build $Host_ with the .NET Framework's csc" {
        if (Get-Process sc1-host -ErrorAction SilentlyContinue) { return "a variant runs: keeping the built host" }
        Copy-Item (Join-Path $PSScriptRoot "sc1-host.cs") (Join-Path $Bin "sc1-host.cs") -Force
        Native $Csc @("/nologo", "/target:exe", "/optimize", "/out:$Host_", "/r:System.ServiceProcess.dll", (Join-Path $Bin "sc1-host.cs"))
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
            if (-not (Test-Path "$D\ext4.vhdx")) { Native "wsl.exe" @("--import", $AdminDistro, $D, $Rootfs, "--version", "2") } else { "already imported" }
        }
    }
    $Need = @($Variants | ForEach-Object { $AllVariants[$_].Account } | Where-Object { $_ -notlike "NT SERVICE\*" } | ForEach-Object { $_ -replace '^\.\\', '' } | Sort-Object -Unique)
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
                    -UserMayNotChangePassword -AccountNeverExpires -Description "Ragon SC1 probe (temporary)" | Out-Null
            } else { Set-LocalUser $U -Password (ConvertTo-SecureString $Passwords[$U] -AsPlainText -Force) }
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
            if ($Payload -eq "wsl") { Set-Content -Encoding Ascii (Join-Path $Dir "stop.cmd") "@echo off`r`nwsl.exe --terminate SC1-$V" }
            foreach ($F in @("identity.txt", "heartbeat.txt", "payload.log")) { Remove-Item (Join-Path $Dir $F) -ErrorAction SilentlyContinue }
        }
        $Exe = "`"$Host_`""
        if ($Spec.Kind -eq "service") {
            Step "create service RagonSc1-$V as $($Spec.Account), start on demand" {
                if (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue) { return "already there" }
                $A = @("create", "RagonSc1-$V", "binPath=", "$Exe service $V", "start=", "demand", "obj=", $Spec.Account)
                if ($Spec.Account -notlike "NT SERVICE\*") { $A += @("password=", $Passwords[($Spec.Account -replace '^\.\\', '')]) }
                $R = Native "sc.exe" $A
                $R | Where-Object { $_ -notmatch "password" }
            }
        } else {
            Step "register task $TaskPath`RagonSc1-$V at startup as $($Spec.Account), logon $($Spec.Logon)" {
                $Action = New-ScheduledTaskAction -Execute $Host_ -Argument "run $V"
                $Trigger = New-ScheduledTaskTrigger -AtStartup
                $Settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries `
                    -DontStopIfGoingOnBatteries -MultipleInstances IgnoreNew
                if ($Spec.Logon -eq "Password") {
                    Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -Action $Action -Trigger $Trigger -Settings $Settings `
                        -User $Spec.Account -Password $Passwords[$Spec.Account] -RunLevel Limited -Force | Out-Null
                } else {
                    $P = New-ScheduledTaskPrincipal -UserId $Spec.Account -LogonType $Spec.Logon -RunLevel Limited
                    try {
                        Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -Action $Action -Trigger $Trigger -Settings $Settings `
                            -Principal $P -Force -ErrorAction Stop | Out-Null
                    } catch {
                        "refused for this session: $($_.Exception.Message.Trim())"
                        Register-AsSystem $V $Spec
                    }
                }
                Variant-State $V
            }
        }
        $Who = $Spec.Account -replace '^\.\\', ''
        Step "let $Who modify $Dir" { Native "icacls.exe" @($Dir, "/grant", "${Who}:(OI)(CI)M") }
    }
    $Passwords.Clear()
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
    Register-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -Action $HA -Principal $HP -Force | Out-Null
    Start-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register"
    $Until = (Get-Date).AddSeconds(60)
    while ((Get-Date) -lt $Until -and -not (Test-Path "$Script.out")) { Start-Sleep 2 }
    Start-Sleep 1
    Unregister-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-register" -Confirm:$false
    Get-Content "$Script.out" -ErrorAction SilentlyContinue
    Remove-Item $Script, "$Script.out" -ErrorAction SilentlyContinue
}

function Phase-Start {
    Say "signed in: $(Signed-In)"
    if ($Payload -eq "wsl") { Step "one-shot start of $AdminDistro from this (administrator) session" { Native "wsl.exe" @("-d", $AdminDistro, "--exec", "/bin/true") } }
    foreach ($V in $Variants) { Start-Variant $V }
}

function Phase-Check {
    $Os = Get-CimInstance Win32_OperatingSystem
    Say "boot=$($Os.LastBootUpTime.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')) signed in: $(Signed-In)"
    Say "this session: user=$([Security.Principal.WindowsIdentity]::GetCurrent().Name) session=$((Get-Process -Id $PID).SessionId)"
    if ($Payload -eq "wsl" -and (Wsl-Ready)) { Say "administrator's view:"; Native "wsl.exe" @("--list", "--verbose") | ForEach-Object { "    $_" } }
    foreach ($V in $Variants) { Show-Variant $V }
}

function Phase-Cycle {
    if ($Payload -ne "wsl") { throw "cycle needs -Payload wsl" }
    Step "wsl --shutdown as the administrator" { Native "wsl.exe" @("--shutdown") }
    Start-Sleep 30
    Phase-Check
    foreach ($V in $Variants) { Stop-Variant $V }
    Start-Sleep 5
    foreach ($V in $Variants) { Start-Variant $V }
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

function Phase-Cleanup {
    $Sids = @{}
    foreach ($V in $Variants) { $A = $AllVariants[$V].Account; $S = Sid-Of $A; if ($S) { $Sids[$S] = $A } }
    if ($Payload -eq "wsl") {
        foreach ($V in $Variants) {
            $Dir = Join-Path $Base $V
            if (-not (Test-Path (Join-Path $Dir "distro\ext4.vhdx"))) { continue }
            Stop-Variant $V
            Step "unregister SC1-$V as its own account" {
                Set-Content -Encoding Ascii (Join-Path $Dir "payload.cmd") (Unregister-Text $V)
                Remove-Item (Join-Path $Dir "stop.cmd") -ErrorAction SilentlyContinue
                Remove-Item (Join-Path $Dir "payload.log") -ErrorAction SilentlyContinue
                Start-Variant $V
                $Until = (Get-Date).AddSeconds(120)
                while ((Get-Date) -lt $Until -and -not ((Get-Content (Join-Path $Dir "heartbeat.txt") -ErrorAction SilentlyContinue) -match "payload=exited")) { Start-Sleep 3 }
                Get-Content (Join-Path $Dir "payload.log") -ErrorAction SilentlyContinue
            }
        }
        Step "unregister $AdminDistro" { if (Wsl-Ready) { Native "wsl.exe" @("--unregister", $AdminDistro) } }
    }
    foreach ($V in $Variants) {
        Stop-Variant $V
        if ($AllVariants[$V].Kind -eq "service") { Step "delete service RagonSc1-$V" { if (Get-Service "RagonSc1-$V" -ErrorAction SilentlyContinue) { Native "sc.exe" @("delete", "RagonSc1-$V") } } }
        else { Step "unregister task RagonSc1-$V" { Unregister-ScheduledTask -TaskPath $TaskPath -TaskName "RagonSc1-$V" -Confirm:$false -ErrorAction SilentlyContinue } }
    }
    Step "remove the task folder $TaskPath when empty" {
        $Svc = New-Object -ComObject Schedule.Service; $Svc.Connect()
        try { $F = $Svc.GetFolder($TaskPath.TrimEnd('\')); if ($F.GetTasks(1).Count -eq 0) { $Svc.GetFolder("\").DeleteFolder("RagonSc1", 0); "removed" } } catch { "absent" }
    }
    foreach ($U in @($SvcUser, $TaskUser)) {
        if (-not (Get-LocalUser $U -ErrorAction SilentlyContinue)) { continue }
        $S = Sid-Of $U; if ($S) { $Sids[$S] = $U }
        foreach ($Right in @("SeServiceLogonRight", "SeBatchLogonRight")) { Step "remove $Right from $U" { Native $Host_ @("rights", "remove", $U, $Right) } }
        Step "delete the local user $U" { Remove-LocalUser $U }
    }
    # By SID for the users just deleted, and by path for any profile an earlier run left
    # behind: the User Profile Service can keep a hive loaded after its last process
    # exits ("in use" until the next boot), so a later cleanup removes it then.
    $Profiles = @(Get-CimInstance Win32_UserProfile | Where-Object { $Sids.ContainsKey($_.SID) -or $_.LocalPath -match '\\RagonSc1' })
    foreach ($P in $Profiles) {
        Step "remove the profile $($P.LocalPath)" {
            if ($P.Loaded) { "still loaded (held by the User Profile Service); removed by a cleanup after the next boot" }
            else { $P | Remove-CimInstance; "removed $($P.LocalPath)" }
        }
    }
    Step "remove $Base" { if (Test-Path $Base) { Remove-Item -Recurse -Force $Base } }
}

function Phase-AfterBoot {
    Phase-Check
    $Boot = (Get-CimInstance Win32_OperatingSystem).LastBootUpTime.ToUniversalTime()
    foreach ($V in $Variants) {
        $Log = Join-Path (Join-Path $Base $V) "payload.log"
        $First = if (Test-Path $Log) { (Get-Content $Log -TotalCount 1) } else { "none" }
        Say "$V first payload line after boot $($Boot.ToString('HH:mm:ssZ')): $First"
    }
}

if ($Phase -ne "snapshot") { Require-Admin }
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
