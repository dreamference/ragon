# est_minutes=25
# Windows sandbox rules and folder sharing (#4919), what only Windows can show: read denials that come off
# (#1256), one network setting for two sessions (#2824), passwords for two accounts (#2833, #4168), a folder
# by its short name (#4117) and the bash of a night task's tests (#3958).
#
#   powershell -File runs\4919.ps1 -Ragon <ragon.exe of this head> [-Export <built codex-rs>] [-Python <python.exe>]
#
# In an ELEVATED window of a PC without a counted run and without sandboxed sessions: the sandbox's accounts,
# their network rules and two test accounts are set up on it. Its Ragon homes are folders of this run.
# -Export runs the crates' own Windows tests too; without it, or without -Python, the result is FAIL.
param([Parameter(Mandatory)][string]$Ragon, [string]$Export = '', [string]$Python = '')
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Head = if ($env:RAGON_RUN_HEAD) { $env:RAGON_RUN_HEAD } else { 'unknown' }
$Failed = @()
# Not in the temp folder: every sandboxed command may write there.
$Work = Join-Path "$env:SystemDrive\" ("ragon-4919-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$Started = @()
$Kept = @{}
foreach ($Name in 'CODEX_HOME', 'HTTP_PROXY', 'CODEX_NETWORK_ALLOW_LOCAL_BINDING', 'DREAMFERENCE_RAGON_AIRGAPPED') {
  $Kept[$Name] = [Environment]::GetEnvironmentVariable($Name)
}

function Step([string]$Name, [scriptblock]$Body) {
  try { & $Body; Write-Host "PASS  $Name" } catch { $script:Failed += $Name; Write-Host "FAIL  ${Name}: $_" }
}
function Need([bool]$Ok, [string]$Why) { if (-not $Ok) { throw $Why } }
# Native commands write to stderr; that is output here, not a terminating error.
function Sandboxed([string[]]$Config, [string[]]$Command) {
  $ErrorActionPreference = 'Continue'
  $Out = & $Ragon sandbox -c windows.sandbox=elevated @Config -- @Command 2>&1 | Out-String
  Write-Host "  exit ${LASTEXITCODE}: $($Out.Trim())"
  @{ Exit = $LASTEXITCODE; Out = $Out }
}
function Cargo([string[]]$Words, [int]$AtLeast) {
  Push-Location $Export
  try {
    $ErrorActionPreference = 'Continue'
    $Said = & cargo test --release @Words 2>&1 | Out-String -Stream
    $Code = $LASTEXITCODE
  } finally { Pop-Location }
  $Said | Select-String '^(test |error)' | ForEach-Object { Write-Host "  $($_.Line)" }
  $Ran = @($Said | Where-Object { $_ -match '^test .* \.\.\. ok$' }).Count
  Need ($Code -eq 0 -and $Ran -ge $AtLeast) "cargo exit $Code, $Ran tests passed, at least $AtLeast expected"
}
# The entries of a folder that deny something.
function Denials([string]$Path) { @((Get-Acl -LiteralPath $Path).Access | Where-Object { $_.AccessControlType -eq 'Deny' }) }

try {
  if (Get-Command git -CommandType Application -ErrorAction SilentlyContinue) {
    $ErrorActionPreference = 'Continue'
    $Said = & git -C $Root rev-parse HEAD 2>$null
    if ($LASTEXITCODE -eq 0) { $Head = "$Said" }
    $ErrorActionPreference = 'Stop'
  }
  $Me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
  Need $Me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator) 'start this script in an elevated window'
  $Ragon = (Resolve-Path -LiteralPath $Ragon).Path
  $Space = Join-Path $Work 'a long workspace'
  $Secret = Join-Path $Space 'secret'
  New-Item -ItemType Directory -Force $Secret, (Join-Path $Work 'home') | Out-Null
  Set-Content (Join-Path $Secret 'text.txt') 'run-4919-secret'
  $env:CODEX_HOME = Join-Path $Work 'home'
  $env:HTTP_PROXY = $env:CODEX_NETWORK_ALLOW_LOCAL_BINDING = $env:DREAMFERENCE_RAGON_AIRGAPPED = $null
  Set-Location $Space

  Step 'the crates on this Windows (#1256, #2824, #2833, #4168)' {
    Need ($Export -ne '') 'no -Export given'
    Cargo @('-p', 'ragon-deny-read') 7
    Cargo @('-p', 'ragon-sandbox-network', '--', '--include-ignored') 10
    Cargo @('-p', 'ragon-launcher', '--lib', 'long_folder::') 3
    Cargo @('-p', 'ragon-launcher', '--lib', 'sandbox_share::two_accounts::', '--', '--ignored') 4
  }

  $Rules = "':root'='read',':workspace_roots'='write'"
  $Open = @('-c', 'default_permissions=run', '-c', "permissions.run.filesystem={$Rules}")
  $Denied = @('-c', 'default_permissions=run', '-c', "permissions.run.filesystem={$Rules,'$Secret'='deny'}")
  $Read = @('cmd.exe', '/c', 'type secret\text.txt')

  Step 'a read denial comes off with its profile (#1256)' {
    Need ((Sandboxed $Open $Read).Out -match 'run-4919-secret') 'the folder could not be read before, so nothing is proved'
    $Before = (Get-Acl -LiteralPath $Secret).Sddl
    $Refused = Sandboxed $Denied $Read
    Need ($Refused.Exit -ne 0 -and $Refused.Out -notmatch 'run-4919-secret') 'the denied folder was read'
    Need ((Sandboxed $Open $Read).Out -match 'run-4919-secret') 'the folder stayed denied'
    Need ((Get-Acl -LiteralPath $Secret).Sddl -eq $Before) 'the permissions are not as they were'
  }

  # A command leaves a process behind in each of these ways. For as long as it runs, the denial must stay.
  # One that a Windows service starts for the command is not in the command's job: if such a way works in the
  # sandbox at all, this step fails, and that is the finding it is here for (the open question of #1256).
  $Ways = [ordered]@{
    'a child' = 'Start-Process ping.exe -ArgumentList ''-n 40 127.0.0.1'' -WindowStyle Hidden'
    'WMI' = '([wmiclass]''Win32_Process'').Create(''ping.exe -n 40 127.0.0.1'') | Out-Null'
    'the task scheduler' = 'schtasks /create /tn run4919 /tr ''ping.exe -n 40 127.0.0.1'' /sc once /st 23:59 /f; schtasks /run /tn run4919'
  }
  foreach ($Way in $Ways.Keys) {
    Step "a process left behind through $Way keeps the denial (#1256)" {
      $There = @(Get-Process ping -ErrorAction SilentlyContinue | ForEach-Object { $_.Id })
      Sandboxed $Denied @('powershell.exe', '-NoProfile', '-Command', $Ways[$Way]) | Out-Null
      $Left = @(Get-CimInstance Win32_Process -Filter "Name='ping.exe'" | Where-Object { $There -notcontains $_.ProcessId } |
        Where-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User -like 'CodexSandbox*' })
      if ($Left.Count -eq 0) { Write-Host '  no process of the sandbox was left behind'; return }
      try {
        Sandboxed $Open @('cmd.exe', '/c', 'ver') | Out-Null
        $Alive = @($Left | Where-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
        Need ($Alive.Count -gt 0) 'the process ended too early, so nothing is proved'
        Need ((Denials $Secret).Count -gt 0) 'the denial came off while the process still ran'
      } finally { $Left | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue } }
      Start-Sleep -Seconds 2
      Sandboxed $Open @('cmd.exe', '/c', 'ver') | Out-Null
      Need ((Denials $Secret).Count -eq 0) 'the denial stayed after the last process'
    }
  }
  $ErrorActionPreference = 'Continue'
  & schtasks /delete /tn run4919 /f 2>&1 | Out-Null
  $ErrorActionPreference = 'Stop'

  Step 'the network is not opened while an air-gapped command runs (#2824)' {
    $Flag = Join-Path $Space 'started.txt'
    $env:DREAMFERENCE_RAGON_AIRGAPPED = 'on'
    $Long = Start-Process -FilePath $Ragon -PassThru -WindowStyle Hidden -WorkingDirectory $Space -ArgumentList `
      'sandbox -c windows.sandbox=elevated -c sandbox_mode=workspace-write -- cmd.exe /c "echo on>started.txt & ping -n 60 127.0.0.1"'
    $script:Started += $Long
    $env:DREAMFERENCE_RAGON_AIRGAPPED = $null
    $End = (Get-Date).AddMinutes(3)
    while (-not (Test-Path $Flag)) { Need ((Get-Date) -lt $End -and -not $Long.HasExited) 'the air-gapped command did not start'; Start-Sleep -Milliseconds 200 }
    $env:CODEX_HOME = Join-Path $Work 'second home'
    New-Item -ItemType Directory -Force $env:CODEX_HOME | Out-Null
    $env:HTTP_PROXY = 'http://127.0.0.1:8899'
    $env:CODEX_NETWORK_ALLOW_LOCAL_BINDING = '1'
    try {
      $Second = Sandboxed @('-c', 'sandbox_mode=workspace-write') @('cmd.exe', '/c', 'echo ran')
      Need (-not $Long.HasExited) 'the air-gapped command ended too early, so nothing is proved'
      Need ($Second.Exit -ne 0 -and $Second.Out -match 'network was not opened') 'the second session was not refused with the plain message'
      & taskkill.exe /f /t /pid $Long.Id | Out-Null
      $End = (Get-Date).AddSeconds(75)
      do {
        Start-Sleep -Seconds 5
        $Second = Sandboxed @('-c', 'sandbox_mode=workspace-write') @('cmd.exe', '/c', 'echo ran')
      } while ($Second.Exit -ne 0 -and (Get-Date) -lt $End)
      Need ($Second.Exit -eq 0) 'the second session was still refused after the command had ended'
    } finally {
      $env:HTTP_PROXY = $env:CODEX_NETWORK_ALLOW_LOCAL_BINDING = $null
      $env:CODEX_HOME = Join-Path $Work 'home'
    }
  }

  Step 'PowerShell works in a folder given by its short name (#4117)' {
    $Short = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($Space).ShortPath
    Need ($Short -match '~') 'this drive makes no short names, so nothing is proved: fsutil 8dot3name set <drive> 0'
    $Command = @('powershell.exe', '-NoProfile', '-Command', 'Set-Content made.txt ok; (Get-Item .).FullName')
    [Environment]::CurrentDirectory = $Short
    Set-Location -LiteralPath $Short
    try {
      Need ((Sandboxed @('-c', 'sandbox_mode=workspace-write') $Command).Out -match [regex]::Escape($Space)) 'the folder was not used by its long name'
      Need ("$(Get-Content (Join-Path $Space 'made.txt'))" -eq 'ok') 'the file was not written'
    } finally { Set-Location $Space; [Environment]::CurrentDirectory = $Space }
  }

  Step 'the tests of a night task run in Git''s bash (#3958)' {
    Need ($Python -ne '') 'no -Python given'
    $Script = Join-Path $Work 'night.py'
    Set-Content $Script @'
import os, subprocess, sys
from dreamference.night_shift.night_shift_task_run import NightShiftTaskRun as Run
command, extra = Run.sandboxed_test_command(sys.argv[1], "uname -s", "off", None)
print(command)
sys.exit(subprocess.run(command, env={**os.environ, **extra}).returncode)
'@
    Push-Location $Root
    try {
      $ErrorActionPreference = 'Continue'
      $env:PYTHONPATH = $Root
      $Out = & $Python $Script $Ragon 2>&1 | Out-String
      $Code = $LASTEXITCODE
    } finally { Pop-Location; $env:PYTHONPATH = $null }
    Write-Host "  exit ${Code}: $($Out.Trim())"
    Need ($Code -eq 0 -and $Out -match '(?m)^(MINGW|MSYS)') 'it was not Git''s bash'
  }
} catch {
  $Failed += 'the preparation'
  Write-Host "FAIL  $_"
} finally {
  foreach ($Process in $Started) { if (-not $Process.HasExited) { & taskkill.exe /f /t /pid $Process.Id 2>&1 | Out-Null } }
  foreach ($Name in $Kept.Keys) { [Environment]::SetEnvironmentVariable($Name, $Kept[$Name]) }
  Set-Location $Root
  Remove-Item -Recurse -Force -LiteralPath $Work -ErrorAction SilentlyContinue
}
$Result = if ($Failed.Count) { 'FAIL' } else { 'PASS' }
"RUN-RESULT issue=4919 result=$Result platform=windows head=$Head needs=clean-install"
exit [int]($Failed.Count -gt 0)
