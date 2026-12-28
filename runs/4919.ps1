# est_minutes=35
# Windows sandbox rules and folder sharing (#4919), what only Windows can show: read denials that come off
# (#1256), one network setting for two sessions (#2824), passwords for two accounts (#2833, #4168), a folder
# by its short name (#4117) and the bash of a night task's tests (#3958).
#
#   powershell -File runs\4919.ps1 -Ragon <ragon.exe of this head> [-Export <built codex-rs>] [-Python <python.exe>]
#
# In an ELEVATED window of a PC without a counted run and without sandboxed sessions: the sandbox's accounts,
# their network rules and two test accounts are set up on it. Its Ragon homes are folders of this run.
# -Export runs the crates' own Windows tests too; without it, or without -Python, the result is FAIL. So it is
# when a step is INCONCLUSIVE: what a step did not get to see is not taken for proved.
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
# How many entries of a folder are the one Ragon adds: for the sandbox's group, with the rights no other tool
# writes (0x1a0089: reads and taking ownership), for all that is in it (3), and not inherited (that adds 16).
function RagonDenials([string]$Path) {
  $Group = ([Security.Principal.NTAccount]'CodexSandboxUsers').Translate([Security.Principal.SecurityIdentifier]).Value
  $Raw = [Security.AccessControl.RawSecurityDescriptor]::new((Get-Acl -LiteralPath $Path).GetSecurityDescriptorBinaryForm(), 0)
  @($Raw.DiscretionaryAcl | Where-Object {
    $_ -is [Security.AccessControl.CommonAce] -and $_.AceQualifier -eq 'AccessDenied' -and -not $_.IsCallback -and
      $_.SecurityIdentifier.Value -eq $Group -and $_.AccessMask -eq 0x1a0089 -and [int]$_.AceFlags -eq 3
  }).Count
}
# The processes of this run with this mark in their command line, and whose they are.
function Marked([string]$Mark) {
  @(Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($Mark) } | ForEach-Object {
    $User = try { (Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User } catch { '' }
    [pscustomobject]@{ Id = $_.ProcessId; Since = $_.CreationDate; User = $User }
  })
}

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
    Cargo @('-p', 'ragon-deny-read') 12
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
    Need ((RagonDenials $Secret) -eq 1) 'the denied folder does not have exactly one entry of Ragon'
    Need ((Sandboxed $Open $Read).Out -match 'run-4919-secret') 'the folder stayed denied'
    Need ((Get-Acl -LiteralPath $Secret).Sddl -eq $Before) 'the permissions are not as they were'
  }

  # A command starts a process that outlives it, in each of these ways. Each has to end in one of two: Windows
  # refused it, with the error that says so, or it started and the denial stayed while it was seen to run.
  # Everything else is INCONCLUSIVE. What a Windows service starts for the command is not in the command's job:
  # if such a way works in the sandbox at all, its step fails, and that is the finding it is here for (the open
  # question of #1256). A process that is left behind keeps its denial until a restart, so each way has a folder
  # of its own: otherwise the first one would keep the denial for all others.
  $Task = "ragon-4919-$([guid]::NewGuid().ToString('N'))"
  $Shell = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
  $Ways = [ordered]@{
    'a child' = 'Way { Start-Process -FilePath $Shell -ArgumentList $Words -WindowStyle Hidden }'
    'WMI' = @'
Way {
  $Made = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{ CommandLine = "`"$Shell`" $Words" }
  if ($Made.ReturnValue -eq 2) { throw [UnauthorizedAccessException]'Win32_Process.Create returned 2, access denied' }
  if ($Made.ReturnValue -ne 0) { throw "Win32_Process.Create returned $($Made.ReturnValue)" }
}
'@
    # As this account without its password (2), then only while it is logged on (3).
    'the task scheduler' = @'
foreach ($Logon in 2, 3) {
  $Said = Way {
    $Service = New-Object -ComObject Schedule.Service
    $Service.Connect()
    $Plan = $Service.NewTask(0)
    $Plan.Settings.DisallowStartIfOnBatteries = $false
    $Plan.Settings.StopIfGoingOnBatteries = $false
    $Action = $Plan.Actions.Create(0)
    $Action.Path = $Shell
    $Action.Arguments = $Words
    $Me = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $Made = $Service.GetFolder('\').RegisterTaskDefinition($Task, $Plan, 6, $Me, $null, $Logon)
    $null = $Made.Run($null)
  }
  $Said
  if ($Said -eq 'WAY started') { break }
}
'@
    # Not in this process: Windows' COM service starts the server, and that starts the program.
    'COM' = @'
Way {
  $Console = New-Object -ComObject MMC20.Application
  try { $Console.Document.ActiveView.ExecuteShellCommand($Shell, $null, $Words, 'Minimized') } finally { $Console.Quit() }
}
'@
  }
  # Says how a way ended: started, or all error codes that came with the refusal.
  $Way = @'
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
function Way([scriptblock]$Body) {
  try { $null = & $Body; 'WAY started' } catch {
    $Codes = @()
    for ($Why = $_.Exception; $Why; $Why = $Why.InnerException) {
      $Codes += '0x{0:x8}' -f $Why.HResult
      if ($Why.PSObject.Properties['NativeErrorCode']) { $Codes += "native:$($Why.NativeErrorCode)" }
    }
    "WAY failed $($Codes -join ' ') $("$($_.Exception.Message)" -replace '\s+', ' ')"
  }
}
'@
  # E_ACCESSDENIED, WBEM_E_ACCESS_DENIED and the same of the CIM commands, among the codes and not in the text.
  $Denies = '^WAY failed ((0x[0-9a-f]{8}|native:\w+) )*?(0x80070005|0x80041003|native:AccessDenied) '
  $Number = 0
  # Not $Name: Step has that itself, and its block would see that one.
  foreach ($By in $Ways.Keys) {
    $Number++
    Step "a process left behind through $By keeps the denial (#1256)" {
      $Mark = "ragon-4919-$([guid]::NewGuid().ToString('N'))"
      $Own = Join-Path $Space "secret $Number"
      New-Item -ItemType Directory -Force $Own | Out-Null
      $Deny = @('-c', 'default_permissions=run', '-c', "permissions.run.filesystem={$Rules,'$Own'='deny'}")
      $Look = @('cmd.exe', '/c', 'ver')
      try {
        # Without a process that is left behind the denial comes off here, so that one is what keeps it.
        Need ((Sandboxed $Deny $Look).Exit -eq 0 -and (RagonDenials $Own) -eq 1) 'INCONCLUSIVE: the denial was not put in place'
        Need ((Sandboxed $Open $Look).Exit -eq 0 -and (RagonDenials $Own) -eq 0) 'INCONCLUSIVE: the denial stays without any process'

        $Text = "`$Shell = '$Shell'`n`$Task = '$Task'`n`$Words = '-NoProfile -WindowStyle Hidden -Command `"Start-Sleep -Seconds 600 # $Mark`"'`n$Way`n$($Ways[$By])"
        # Encoded, so that the mark is in no command line but that of the process it starts.
        $Code = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($Text))
        $Ran = Sandboxed $Deny @('powershell.exe', '-NoProfile', '-EncodedCommand', $Code)
        $Said = @($Ran.Out -split '\r?\n' | Where-Object { $_ -like 'WAY *' })
        $End = (Get-Date).AddSeconds($(if ($Said -contains 'WAY started') { 30 } else { 5 }))
        do { Start-Sleep -Milliseconds 500; $Left = @(Marked $Mark) } while ($Left.Count -eq 0 -and (Get-Date) -lt $End)
        $Left | ForEach-Object { Write-Host "  started: process $($_.Id) of '$($_.User)'" }

        if ($Left.Count -gt 0) {
          Need (@($Left | Where-Object { $_.User -notlike 'CodexSandbox*' }).Count -eq 0) 'it runs under an account that is not the sandbox''s, or not known'
          Need ((Sandboxed $Open $Look).Exit -eq 0) 'INCONCLUSIVE: the next command did not run, so nothing asked for the denial to come off'
          $There = RagonDenials $Own
          $Alive = @(Marked $Mark | Where-Object { $Now = $_; $Left | Where-Object { $_.Id -eq $Now.Id -and $_.Since -eq $Now.Since } })
          Need ($Alive.Count -gt 0) 'INCONCLUSIVE: the process ended too early'
          Need ($There -eq 1) 'the denial came off while the process still ran'
          Write-Host '  it started, and the denial stayed while it ran'
        } elseif ($By -ne 'a child' -and $Said.Count -gt 0 -and @($Said | Where-Object { $_ -notmatch $Denies }).Count -eq 0) {
          Need ((Sandboxed $Open $Look).Exit -eq 0 -and (RagonDenials $Own) -eq 0) 'the denial stayed although nothing was started'
          Need (@(Marked $Mark).Count -eq 0) 'INCONCLUSIVE: it was refused, and yet its process is there'
          Write-Host '  Windows refused it: access denied'
        } else {
          $Info = Get-ScheduledTaskInfo -TaskName $Task -ErrorAction SilentlyContinue
          if ($Info) { Write-Host ('  the last result of the task is 0x{0:x8}' -f $Info.LastTaskResult) }
          throw 'INCONCLUSIVE: no process was seen, and no error says that access was denied'
        }
      } finally {
        # The task first: it could start one more. Only what has the name or the mark of this run.
        if (Get-ScheduledTask -TaskName $Task -ErrorAction SilentlyContinue) { Unregister-ScheduledTask -TaskName $Task -Confirm:$false }
        Marked $Mark | ForEach-Object { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue }
      }
    }
  }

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
