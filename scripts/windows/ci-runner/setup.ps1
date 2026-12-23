# Sets up the 0.9.11 Windows sidecar runner on a Windows 11 box: one script, run as the box's
# administrator in Windows PowerShell, idempotent. Docs: docs/dev/ci-runners.md, "The 0.9.11 Windows
# sidecar runner". From the node, with the registration token only on stdin (never in a command
# line that ssh or Windows would log), after copying this folder to C:\ci-runner-setup:
#
#   { echo "\$env:RAGON_RUNNER_TOKEN='$(gh api -X POST \
#       repos/dreamference/ragon/actions/runners/registration-token --jq .token)'"; \
#     echo '& C:\ci-runner-setup\setup.ps1'; } | ssh <box> powershell -NoProfile -Command -
#
# Add -DryRun to list what it would change; it changes nothing and needs no token.
#
# Steps, each skipped when already done:
#   1. the hidden local account ghrunner (a member of Users only, never an administrator)
#   2. the hooks in C:\actions-runner-rel11-hooks, read-only to ghrunner (inheritance cut, since
#      C:\ lets every signed-in user modify what is created under it)
#   3. C:\ci-lock and C:\ci-lock\shared: the two-level box lock (box-lock.ps1) that runner jobs
#      (shared) and box proofs run over ssh (shared or exclusive) use together
#   4. the runner (its SHA-256 checked against the release notes) in C:\actions-runner-rel11,
#      registered to dreamference/ragon as a service that runs as ghrunner (only with a token)
#   5. its .env naming the hooks, read-only to ghrunner, delete-child denied to ghrunner on the
#      runner folder (its group has full control there), and a service restart
#
# A second runner instance for parallel test jobs: -Name rel11-win3-2 -RunnerDir C:\actions-runner-rel11-2
# -Jobs 4 (same account and hooks; its own folder, work tree and cargo target).
#
# Pause for a gate night: Stop-Service <service>; resume: Start-Service <service>. Both print here.
param(
    [string]$Name = "rel11-win3",
    [string]$Labels = "rel11-win",
    [string]$RunnerDir = "C:\actions-runner-rel11",
    [string]$HooksDir = "C:\actions-runner-rel11-hooks",
    [string]$Account = "ghrunner",
    # Empty = the latest release. 2.339.0's config.cmd fails on Windows 11 26H2 with a
    # PlatformNotSupportedException in its service helper; 2.338.2 configures, then updates itself.
    [string]$RunnerVersion = "2.338.2",
    # cargo jobs per runner instance; several instances on one box (train inbox 146) each take fewer.
    [int]$Jobs = 0,
    [switch]$DryRun
)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$repo = "dreamference/ragon"
$service = "actions.runner.$($repo -replace '/', '-').$Name"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin -and -not $DryRun) { throw "run this as the box's administrator" }

function Step([string]$what) { if ($DryRun) { Write-Host "would: $what" } else { Write-Host "doing: $what" } }

function Protect([string]$path, [string]$runnerRights) {
    # SYSTEM and Administrators full control, the runner account only $runnerRights, nothing inherited.
    $acl = Get-Acl $path
    $acl.SetAccessRuleProtection($true, $false)
    foreach ($rule in @($acl.Access)) { [void]$acl.RemoveAccessRule($rule) }
    $inherit = if ((Get-Item $path).PSIsContainer) { "ContainerInherit,ObjectInherit" } else { "None" }
    foreach ($who in "NT AUTHORITY\SYSTEM", "BUILTIN\Administrators") {
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($who, "FullControl", $inherit, "None", "Allow")))
    }
    $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule("$env:COMPUTERNAME\$Account", $runnerRights, $inherit, "None", "Allow")))
    Set-Acl -Path $path -AclObject $acl
}

function NewPassword {
    # 32 characters from a CSPRNG, with each class Windows' complexity rule asks for; never printed.
    $sets = "ABCDEFGHJKLMNPQRSTUVWXYZ", "abcdefghijkmnopqrstuvwxyz", "23456789", "!#%+-.=?@_"
    $all = -join $sets
    $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
    $bytes = New-Object byte[] 32
    $rng.GetBytes($bytes)
    $chars = for ($i = 0; $i -lt 32; $i++) { $set = if ($i -lt 4) { $sets[$i] } else { $all }; $set[$bytes[$i] % $set.Length] }
    -join $chars
}

# 1. The account.
$user = Get-LocalUser -Name $Account -ErrorAction SilentlyContinue
# net.exe, not Get-LocalGroupMember: the cmdlet fails on a group that holds an unresolvable SID.
if ($user -and ((net.exe localgroup Administrators) -contains $Account)) {
    throw "$Account is an administrator; refusing (the runner must stay unprivileged)"
}
$password = $null
if (-not $user) {
    Step "create the local account $Account (Users only, hidden from the sign-in screen)"
    if (-not $DryRun) {
        $password = NewPassword
        $secure = ConvertTo-SecureString $password -AsPlainText -Force
        New-LocalUser -Name $Account -Password $secure -PasswordNeverExpires -AccountNeverExpires `
            -Description "Actions runner, rel11 sidecars, no admin" | Out-Null
        Add-LocalGroupMember -Group Users -Member $Account -ErrorAction SilentlyContinue
        $list = "HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon\SpecialAccounts\UserList"
        New-Item -Path $list -Force | Out-Null
        New-ItemProperty -Path $list -Name $Account -Value 0 -PropertyType DWord -Force | Out-Null
    }
}

# 2. The hooks.
Step "install the hooks in $HooksDir, read-only to $Account"
if (-not $DryRun) {
    New-Item -ItemType Directory -Force -Path $HooksDir | Out-Null
    Copy-Item -Force (Join-Path $here "job-started.ps1"), (Join-Path $here "job-completed.ps1"), (Join-Path $here "box-lock.ps1") $HooksDir
    Protect $HooksDir "ReadAndExecute"
}

# 3. The lock folder.
if (-not (Test-Path "C:\ci-lock")) {
    Step "create C:\ci-lock (Users may create and remove the lock)"
    if (-not $DryRun) {
        New-Item -ItemType Directory -Force -Path "C:\ci-lock" | Out-Null
        $acl = Get-Acl "C:\ci-lock"
        $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule("BUILTIN\Users", "Modify", "ContainerInherit,ObjectInherit", "None", "Allow")))
        Set-Acl -Path "C:\ci-lock" -AclObject $acl
    }
}
if (-not (Test-Path "C:\ci-lock\shared")) {
    Step "create C:\ci-lock\shared (one file per shared holder; inherits the Users rule)"
    if (-not $DryRun) { New-Item -ItemType Directory -Force -Path "C:\ci-lock\shared" | Out-Null }
}

# 4. The runner.
$configured = (Test-Path (Join-Path $RunnerDir ".runner")) -and (Get-Service -Name $service -ErrorAction SilentlyContinue)
if (-not $configured) {
    if (-not $env:RAGON_RUNNER_TOKEN -and -not $DryRun) { throw "no registration token in RAGON_RUNNER_TOKEN" }
    # A folder another runner service runs from is never cleared: a second instance given a new -Name
    # but not its own -RunnerDir would otherwise delete the first instance's live runner below.
    $owner = @(Get-CimInstance Win32_Service | Where-Object {
        $_.Name -ne $service -and $_.PathName -and $_.PathName.IndexOf("$RunnerDir\", [StringComparison]::OrdinalIgnoreCase) -ge 0 })
    if ($owner) { throw "$RunnerDir is the folder of the runner service $($owner[0].Name); give $Name its own -RunnerDir" }
    $which = if ($RunnerVersion) { "tags/v$RunnerVersion" } else { "latest" }
    $release = Invoke-RestMethod "https://api.github.com/repos/actions/runner/releases/$which"
    $version = $release.tag_name.TrimStart("v")
    $zip = "actions-runner-win-x64-$version.zip"
    if ($release.body -notmatch "<!-- BEGIN SHA win-x64 -->([0-9a-f]{64})<!-- END SHA win-x64 -->") { throw "no SHA-256 for win-x64 in the runner's release notes" }
    $sha = $Matches[1]
    Step "download the runner $version to $RunnerDir, check its SHA-256, register it as $Name ($Labels) running as $Account"
    if (-not $DryRun) {
        # A folder without a working service (a set-up that stopped half-way) starts again from
        # nothing; --replace below takes over the registration of the same name on GitHub.
        if (Test-Path $RunnerDir) { Remove-Item -Recurse -Force $RunnerDir }
        New-Item -ItemType Directory -Force -Path $RunnerDir | Out-Null
        $file = Join-Path $env:TEMP $zip
        Invoke-WebRequest "https://github.com/actions/runner/releases/download/v$version/$zip" -OutFile $file
        if ((Get-FileHash $file -Algorithm SHA256).Hash.ToLower() -ne $sha) { throw "SHA-256 mismatch for $zip" }
        Expand-Archive -Path $file -DestinationPath $RunnerDir -Force
        Remove-Item $file
        if (-not $password) {
            $password = NewPassword
            Set-LocalUser -Name $Account -Password (ConvertTo-SecureString $password -AsPlainText -Force)
        }
        Push-Location $RunnerDir
        try {
            & .\config.cmd --url "https://github.com/$repo" --token $env:RAGON_RUNNER_TOKEN --name $Name `
                --labels $Labels --work _work --runasservice --windowslogonaccount ".\$Account" `
                --windowslogonpassword $password --unattended --replace | Out-Null
            if ($LASTEXITCODE -ne 0) { throw "config.cmd failed with exit $LASTEXITCODE" }
        } finally { Pop-Location }
        # A new password for the account breaks every other runner service that logs on as it
        # (a second instance on the box): give them the new one too, through CIM, not a command line.
        Get-CimInstance Win32_Service | Where-Object { $_.StartName -eq ".\$Account" -and $_.Name -ne $service } | ForEach-Object {
            Step "give $($_.Name) the account's new password"
            $r = Invoke-CimMethod -InputObject $_ -MethodName Change -Arguments @{ StartPassword = $password }
            if ($r.ReturnValue -ne 0) { throw "could not update $($_.Name): $($r.ReturnValue)" }
        }
    }
}
$password = $null

# 5. The runner's environment.
$jobs = if ($Jobs -gt 0) { $Jobs } else { [Math]::Max(1, [int]((Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors / 2)) }
$envText = "ACTIONS_RUNNER_HOOK_JOB_STARTED=$HooksDir\job-started.ps1`r`n" +
    "ACTIONS_RUNNER_HOOK_JOB_COMPLETED=$HooksDir\job-completed.ps1`r`n" +
    "CARGO_BUILD_JOBS=$jobs`r`n"
$envFile = Join-Path $RunnerDir ".env"
$current = if (Test-Path $envFile) { Get-Content $envFile -Raw } else { "" }
if ($current -ne $envText) {
    Step "write $envFile (the hooks, CARGO_BUILD_JOBS=$jobs), read-only to $Account, and restart $service"
    if (-not $DryRun) {
        [IO.File]::WriteAllText($envFile, $envText)
        Protect $envFile "Read"
        # config.cmd gives the runner's group full control of the runner folder, and full control of a
        # folder lets its holder delete any child whatever the child's own ACL: deny that to the
        # account on the folder itself (not inherited), so a job cannot swap the .env for its own.
        & icacls.exe $RunnerDir /deny "$env:COMPUTERNAME\${Account}:(DC)" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "icacls failed with exit $LASTEXITCODE" }
        Restart-Service -Name $service
    }
}

if (-not $DryRun) {
    $svc = Get-CimInstance Win32_Service -Filter "Name='$service'"
    Write-Host "runner service: $service $($svc.State) as $($svc.StartName)"
}
Write-Host "pause for a gate night: Stop-Service '$service'   resume: Start-Service '$service'"
