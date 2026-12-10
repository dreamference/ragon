# Written by `ragon web public setup` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65).
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not (New-Object Security.Principal.WindowsPrincipal $id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run as an administrator' }
$name = 'ragon-public-web'
$account = 'NT SERVICE\ragon-public-web'
$dir = 'C:\ProgramData\Ragon\public-web'
$ssh = 'C:\Windows\System32\OpenSSH\ssh.exe'
if (-not (Test-Path -LiteralPath $ssh)) { throw 'the OpenSSH client is not installed' }
if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw 'the service exists; uninstall it first' }
$adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')
function Lock-Path($path, $isDir) {
  if ($isDir) { $acl = New-Object Security.AccessControl.DirectorySecurity; $inherit = 'ContainerInherit,ObjectInherit' }
  else { $acl = New-Object Security.AccessControl.FileSecurity; $inherit = 'None' }
  $acl.SetOwner($adminSid)
  $acl.SetAccessRuleProtection($true, $false)
  $acl.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule($adminSid, 'FullControl', $inherit, 'None', 'Allow')))
  Set-Acl -LiteralPath $path -AclObject $acl
}
function Assert-Exact($path) {
  $acl = Get-Acl -LiteralPath $path
  if (-not $acl.AreAccessRulesProtected) { throw ('inherited rights on ' + $path) }
  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value) { throw ('unexpected owner on ' + $path) }
  $rules = @($acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))
  if ($rules.Count -ne 1) { throw ('unexpected entries on ' + $path) }
  if ($rules[0].IdentityReference.Value -ne $adminSid.Value -or $rules[0].IsInherited -or $rules[0].AccessControlType -ne 'Allow' -or $rules[0].FileSystemRights -ne 'FullControl') { throw ('unexpected access on ' + $path) }
}
# The directory is locked and read back (owner, protection, the one entry) before
# anything secret is put in it; explicit entries of an earlier directory are replaced.
New-Item -ItemType Directory -Force -Path $dir | Out-Null
if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'the state directory is a link' }
Lock-Path $dir $true
Assert-Exact $dir
$key = Join-Path $dir 'tunnel_ed25519'
$madeKey = $false
if ((Test-Path -LiteralPath $key) -and ((Get-Acl -LiteralPath $key).GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value)) { throw 'an existing key is not owned by the administrators' }
$rollback = {
  $left = @()
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { $left += 'the service' }
  }
  if ($madeKey) {
    Remove-Item -LiteralPath $key, ($key + '.pub') -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $key) { $left += 'the key' }
  }
  if ($left.Count) { Write-Warning ('rollback left ' + ($left -join ' and ')) }
}
try {
  if (-not (Test-Path -LiteralPath $key)) {
    $madeKey = $true
    & (Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe') -q -t ed25519 -N '' -C ragon-public-web -f $key
    if ($LASTEXITCODE -ne 0) { throw 'ssh-keygen failed' }
  }
  Lock-Path $key $false
  Assert-Exact $key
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
  Set-Content -LiteralPath (Join-Path $dir 'service.json') -Value $config -Encoding ascii
  # The service: automatic start (boot), the virtual account, no extra privileges.
  $bin = '"C:\Program Files\Ragon\ragon.exe" web public-service --config "C:\ProgramData\Ragon\public-web\service.json"'
  $empty = New-Object System.Security.SecureString
  $credential = New-Object System.Management.Automation.PSCredential($account, $empty)
  New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' -StartupType Automatic -Credential $credential | Out-Null
  & sc.exe sidtype $name unrestricted | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe sidtype failed' }
  & sc.exe privs $name SeChangeNotifyPrivilege | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe privs failed' }
  & sc.exe failure $name reset= 86400 actions= restart/10000/restart/10000/restart/60000 | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe failure failed' }
  # The virtual account exists once the service does: only then is it granted its rights.
  & icacls.exe $dir /grant:r 'NT SERVICE\ragon-public-web:(OI)(CI)(RX)'
  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the directory' }
  & icacls.exe $key /grant:r 'NT SERVICE\ragon-public-web:(R)'
  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the key' }
  # Fail closed: read the rights back; anyone but the service account and the
  # administrators, or a wrong owner, removes the service and a key made here.
  $allowed = @($account, 'BUILTIN\Administrators')
  foreach ($item in @($dir, $key)) {
    foreach ($ace in (Get-Acl -LiteralPath $item).Access) {
      if ($ace.IsInherited -or ($allowed -notcontains $ace.IdentityReference.Value)) {
        throw ('unexpected access on ' + $item + ': ' + $ace.IdentityReference.Value)
      }
    }
    if ((Get-Acl -LiteralPath $item).Owner -ne 'BUILTIN\Administrators') {
      throw ('unexpected owner on ' + $item)
    }
  }
} catch {
  & $rollback
  throw
}
Start-Service -Name $name
Write-Output 'ragon-public-web-ready'
Write-Output (Get-Content -LiteralPath ($key + '.pub'))
