# Written by `ragon web public setup` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65).
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not (New-Object Security.Principal.WindowsPrincipal $id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run as an administrator' }
$name = 'ragon-public-web'
$account = 'NT SERVICE\ragon-public-web'
$admins = 'S-1-5-32-544'
$system = 'S-1-5-18'
$installer = 'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464'
$serviceSid = 'S-1-5-80-2574363615-3595169240-614419140-3471976237-1919250439'
$dir = 'C:\ProgramData\Ragon\public-web'
function Get-Problems([string]$path) {
  $sid = [Security.Principal.SecurityIdentifier]
  $item = Get-Item -Force -LiteralPath $path
  if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { return "$path is a link" }
  $acl = Get-Acl -LiteralPath $path
  $owner = $acl.GetOwner($sid).Value
  if (@($admins, $system) -notcontains $owner) { "$path is owned by $owner" }
  foreach ($ace in $acl.GetAccessRules($true, $true, $sid)) {
    $who = $ace.IdentityReference.Value
    if (@($admins, $serviceSid) -notcontains $who) { "$who has access to $path" }
  }
}
function Assert-Closed {
  $found = @(Get-Problems $dir)
  if ($found.Count -eq 0) {
    if (-not (Get-Acl -LiteralPath $dir).AreAccessRulesProtected) {
      $found += "$dir takes access from the folder above it"
    }
    foreach ($child in @(Get-ChildItem -Force -LiteralPath $dir)) {
      if ($child.PSIsContainer) { $found += "$($child.FullName) is a folder" }
      else { $found += @(Get-Problems $child.FullName) }
    }
  }
  if ($found.Count -gt 0) {
    throw ('others could reach the state directory: ' + ($found -join '; ') +
      '. Remove or move it away (do not take it over), then run this again')
  }
}
function Assert-Parents {
  for ($up = Split-Path -Parent $dir; $up; $up = Split-Path -Parent $up) {
    if (-not (Test-Path -LiteralPath $up)) { throw "$up does not exist" }
    $item = Get-Item -Force -LiteralPath $up
    if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "$up is a link" }
    $owner = (Get-Acl -LiteralPath $up).GetOwner([Security.Principal.SecurityIdentifier]).Value
    if (@($admins, $system, $installer) -notcontains $owner) {
      throw "$up is owned by $owner, who could swap the state directory"
    }
  }
}
function New-ClosedDirectory {
  $security = New-Object Security.AccessControl.DirectorySecurity
  $security.SetAccessRuleProtection($true, $false)
  $who = New-Object Security.Principal.SecurityIdentifier $admins
  $security.SetOwner($who)
  $full = @($who, 'FullControl', 'ContainerInherit, ObjectInherit', 'None', 'Allow')
  $security.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule $full))
  # The first is Windows PowerShell 5.1, the second PowerShell 7; both create it with these rights.
  $takes = [type[]]@([string], [Security.AccessControl.DirectorySecurity])
  if ([IO.Directory].GetMethod('CreateDirectory', $takes)) {
    [IO.Directory]::CreateDirectory($dir, $security) | Out-Null
  } else {
    [IO.FileSystemAclExtensions]::CreateDirectory($security, $dir) | Out-Null
  }
}
function Invoke-Tool([string]$tool) {
  & $tool @args | Out-Null
  if ($LASTEXITCODE -ne 0) { throw "$tool failed: $args" }
}
$mutex = New-Object Threading.Mutex($false, 'Global\ragon-public-web-install')
if (-not $mutex.WaitOne(0)) { throw 'an install or a purge of the service is running' }
$ssh = 'C:\Windows\System32\OpenSSH\ssh.exe'
$createdDir = $false; $madeKey = $false; $created = $false; $wrote = $false; $before = $null
function Undo-Install {
  $left = @()
  if ($created) {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { $left += "the service $name" }
  }
  $mine = @()
  if ($madeKey) { $mine += @($key, "$key.pub") }
  if ($wrote -and $null -eq $before) { $mine += $record }
  foreach ($path in $mine) {
    if (Test-Path -LiteralPath $path) {
      try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop } catch { $left += $path }
    }
  }
  if ($wrote -and $null -ne $before) {
    try { [IO.File]::WriteAllBytes($record, $before) } catch { $left += "the new $record" }
  }
  if ($createdDir -and @(Get-ChildItem -Force -LiteralPath $dir).Count -eq 0) {
    try { Remove-Item -LiteralPath $dir -Force -ErrorAction Stop } catch { $left += $dir }
  }
  if ($left.Count -gt 0) { Write-Warning ('could not undo: ' + ($left -join '; ')) }
}
if (-not (Test-Path -LiteralPath $ssh)) { throw 'the OpenSSH client is not installed' }
$key = Join-Path $dir 'tunnel_ed25519'
$record = Join-Path $dir 'service.json'
try {
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw 'the service exists; uninstall it first' }
  # Nothing secret is written before the directory is known to be closed.
  Assert-Parents
  if (-not (Test-Path -LiteralPath $dir)) { New-ClosedDirectory; $createdDir = $true }
  Assert-Closed
  if (-not (Test-Path -LiteralPath $key)) {
    # One string: Windows PowerShell drops an empty argument, and the passphrase is empty.
    $words = '-q -t ed25519 -N "" -C ragon-public-web -f "' + $key + '"'
    $keygen = Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe'
    $madeKey = $true
    $made = Start-Process -FilePath $keygen -ArgumentList $words -NoNewWindow -Wait -PassThru
    if ($made.ExitCode -ne 0) { throw 'ssh-keygen failed' }
  }
  if (Test-Path -LiteralPath $record) { $before = [IO.File]::ReadAllBytes($record) }
  $wrote = $true
  $config = @'
{
  "service": "ragon-public-web",
  "tunnel": [
    "C:\\Windows\\System32\\OpenSSH\\ssh.exe",
    "-N",
    "-i",
    "C:\\ProgramData\\Ragon\\public-web\\tunnel_ed25519",
    "-F",
    "NUL",
    "-o",
    "BatchMode=yes",
    "-o",
    "IdentitiesOnly=yes",
    "-o",
    "ExitOnForwardFailure=yes",
    "-o",
    "ServerAliveInterval=15",
    "-o",
    "ServerAliveCountMax=3",
    "-o",
    "StrictHostKeyChecking=yes",
    "-o",
    "UserKnownHostsFile=C:\\ProgramData\\Ragon\\public-web\\known_hosts",
    "-R",
    "127.0.0.1:8444:127.0.0.1:3443",
    "-R",
    "127.0.0.1:8480:127.0.0.1:3480",
    "tunnel@relay.example.org"
  ],
  "listener": {
    "bind": "127.0.0.1",
    "https_port": 3443,
    "http_port": 3480
  },
  "restart_seconds": 10
}
'@
  Set-Content -LiteralPath $record -Value $config -Encoding ascii
  # ssh-keygen gives its files entries of their own, for the person running this too: drop them.
  Invoke-Tool icacls.exe (Join-Path $dir '*') /setowner ('*' + $admins) /Q
  Invoke-Tool icacls.exe (Join-Path $dir '*') /reset /Q
  Invoke-Tool icacls.exe $key /inheritance:r /grant:r ('*' + $admins + ':(F)') /Q
  Assert-Closed
  # The service: automatic start (boot), the virtual account.
  $bin = '"C:\Program Files\Ragon\ragon.exe" server public-service --config "C:\ProgramData\Ragon\public-web\service.json"'
  New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' -StartupType Automatic | Out-Null
  $created = $true
  # The account by sc.exe, before the first start: New-Service sends an empty password with it,
  # and Windows takes a virtual account with no password only.
  Invoke-Tool sc.exe config $name obj= $account
  Invoke-Tool sc.exe sidtype $name unrestricted
  Invoke-Tool sc.exe privs $name SeChangeNotifyPrivilege
  Invoke-Tool sc.exe failure $name reset= 86400 actions= restart/10000/restart/10000/restart/60000
  Invoke-Tool icacls.exe $dir /grant:r ('*' + $serviceSid + ':(OI)(CI)(RX)') /Q
  Invoke-Tool icacls.exe $key /grant:r ('*' + $serviceSid + ':(R)') /Q
  # Fail closed: read every right back before the service may start.
  Assert-Closed
  Start-Service -Name $name
} catch {
  Undo-Install
  throw
} finally { $mutex.ReleaseMutex() }
Write-Output 'ragon-public-web-ready'
Write-Output (Get-Content -LiteralPath ($key + '.pub'))
