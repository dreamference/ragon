# SC1, the owner's run with three restarts (docs/dev/wsl-service-probe.md, "The owner's run").
# Elevated PowerShell over ssh on the Windows box, from the folder holding sc1-probe.ps1 and
# sc1-host.cs. Each stage ends by saying what to do next. Evidence goes to
# C:\ProgramData\RagonSc1-evidence, which the probe's cleanup does not touch; copy it back
# with scp and scrub it (host name, logins, SIDs, home paths) before it goes into the repository.
#
#   stage 1  snapshot, enable the WSL features                     -> restart
#   stage 2  leftovers, install WSL, set up the five variants, start them -> end the ssh session
#   stage 3  survival after sign-out, wsl --shutdown and restart, arm three variants for boot
#                                                                  -> restart with nobody signed in
#   stage 4  the boot evidence, summary, cleanup                   -> restart
#   stage 5  leftovers, snapshot diff; with -DisableWsl also disable the features (-> restart)
#
# -DryRun is read-only for the evidence: its output goes to its own folder
# <evidence>\dryrun-<UTC time>, never to the live file names, and a real run that finds a file of
# its name already there moves the old one aside (<name>.<UTC time>.prev.txt) instead of overwriting
# it. A step whose probe exits non-zero stops the stage: nothing after it runs.
#
# The User Profile Service keeps a probe account's profile loaded after its last process
# exits, until the next boot, so profiles are removed only in the stage after a restart.
param(
    [Parameter(Mandatory = $true)][ValidateSet(1, 2, 3, 4, 5)][int]$Stage,
    [switch]$DisableWsl,
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"
$Probe = Join-Path $PSScriptRoot "sc1-probe.ps1"
$Ev = "C:\ProgramData\RagonSc1-evidence"
# The three boot variants plus the startup-task fallback under the same service identity
# (the virtual account); that one is recorded as refused where Windows will not register it.
$Boot = "svc-virtual,svc-user,task-user,task-virtual"
$Stamp = (Get-Date).ToUniversalTime().ToString("yyyyMMddTHHmmssZ")
$Out = if ($DryRun) { Join-Path $Ev "dryrun-$Stamp" } else { $Ev }
New-Item -ItemType Directory -Force $Out | Out-Null

# The path a stage's evidence file is written to; a real run's earlier file is kept, not replaced.
function Evidence-File([string]$Name) {
    $F = Join-Path $Out "$Name.txt"
    if (-not $DryRun -and (Test-Path $F)) { Move-Item $F (Join-Path $Out "$Name.$Stamp.prev.txt") }
    $F
}

function Run([string]$Name, [string[]]$Arguments) {
    $File = Evidence-File $Name
    $A = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $Probe) + $Arguments
    if ($DryRun -and $Arguments[1] -notin @("snapshot", "check", "afterboot")) { $A += "-DryRun" }
    Write-Output "== $Name : sc1-probe.ps1 $($Arguments -join ' ')"
    $Prev = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    & powershell.exe @A 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath $File | Select-Object -Last 12
    $Code = $LASTEXITCODE
    $ErrorActionPreference = $Prev
    if ($Code -ne 0) { throw "step $Name failed (exit $Code, see $File): stopping, the later steps depend on it" }
}

function Wait-Seconds([int]$S, [string]$Why) {
    Write-Output "waiting $S s: $Why"
    if (-not $DryRun) { Start-Sleep $S }
}

function Signed-In {
    $Prev = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    $Q = (& query.exe user 2>&1 | ForEach-Object { "$_" }) -join " / "
    $ErrorActionPreference = $Prev
    $Q
}

switch ($Stage) {
    1 {
        Run "1-snapshot-before" @("-Phase", "snapshot")
        Run "1-enable" @("-Phase", "enable")
        Write-Output "NEXT: Restart-Computer -Force; when ssh answers again, run stage 2"
    }
    2 {
        # After the restart nothing holds an earlier run's profiles; a new account must not
        # find its old profile folder in the way.
        Run "2-leftovers" @("-Phase", "cleanup", "-Payload", "standin")
        Run "2-setup" @("-Phase", "setup", "-Payload", "wsl")
        Run "2-start" @("-Phase", "start", "-Payload", "wsl")
        Wait-Seconds 240 "the payloads list the running distributions at +0, +20, +60 and +180 s"
        Run "2-check" @("-Phase", "check", "-Payload", "wsl")
        Write-Output "NEXT: end this ssh session, wait 5 minutes, reconnect, run stage 3"
    }
    3 {
        Run "3-after-signout" @("-Phase", "check", "-Payload", "wsl")
        Run "3-cycle" @("-Phase", "cycle", "-Payload", "wsl")
        Wait-Seconds 240 "the restarted payloads' +180 s listing"
        Run "3-cycle-check" @("-Phase", "check", "-Payload", "wsl")
        Run "3-arm-boot" @("-Phase", "arm-boot", "-Payload", "wsl", "-Variants", $Boot)
        "signed in before the restart: $(Signed-In)" | Tee-Object -FilePath (Evidence-File "3-signed-in")
        Write-Output "NEXT: nobody may sign in at the console. Restart-Computer -Force; wait 10 minutes after ssh answers; run stage 4"
    }
    4 {
        $Up = (Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime
        if ($Up.TotalSeconds -lt 300) { Wait-Seconds ([int](300 - $Up.TotalSeconds)) "the boot payloads' +180 s listing" }
        "signed in after the restart: $(Signed-In)" | Tee-Object -FilePath (Evidence-File "4-signed-in")
        Run "4-afterboot" @("-Phase", "afterboot", "-Payload", "wsl", "-Variants", $Boot)
        # The probe's own VERDICT lines count only evidence written after this boot.
        $File = Join-Path $Out "4-afterboot.txt"
        $Summary = @(Get-Content $File | Where-Object { $_ -match "VERDICT " })
        if ($Summary.Count -ne ($Boot -split ",").Count) { throw "4-afterboot.txt has $($Summary.Count) VERDICT lines, expected $(($Boot -split ',').Count): stopping before cleanup" }
        $Summary | Tee-Object -FilePath (Evidence-File "4-summary")
        Run "4-cleanup" @("-Phase", "cleanup", "-Payload", "wsl")
        Write-Output "NEXT: Restart-Computer -Force (frees the profiles the boot variants held); then run stage 5"
    }
    5 {
        Run "5-leftovers" @("-Phase", "cleanup", "-Payload", "standin")
        Run "5-snapshot-after" @("-Phase", "snapshot")
        $BeforeFile = Join-Path $Ev "1-snapshot-before.txt"
        if (Test-Path $BeforeFile) {
            $Before = Get-Content $BeforeFile | Where-Object { $_ -notmatch "^feature " }
            $After = Get-Content (Join-Path $Out "5-snapshot-after.txt") | Where-Object { $_ -notmatch "^feature " }
            Compare-Object $Before $After | ForEach-Object { "$($_.SideIndicator) $($_.InputObject)" } |
                Tee-Object -FilePath (Evidence-File "5-diff")
        } else { Write-Output "no $BeforeFile (stage 1 not run on this box): no diff" }
        if ($DisableWsl) {
            Run "5-disable" @("-Phase", "disable")
            Write-Output "NEXT: Restart-Computer -Force"
        }
        Write-Output "NEXT: scp $Ev back, scrub it, fill in the readout table of docs/dev/wsl-service-probe.md"
    }
}
