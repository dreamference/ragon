# Written by `ragon web public setup` (specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md PW-65).
param([string]$ConfirmRevoked = '')
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2
$id = [Security.Principal.WindowsIdentity]::GetCurrent()
if (-not (New-Object Security.Principal.WindowsPrincipal $id).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'run as an administrator' }
$name = 'ragon-public-web'
$account = 'NT SERVICE\ragon-public-web'
$serviceSid = 'S-1-5-80-2574363615-3595169240-614419140-3471976237-1919250439'
$readMask = 1179817
$dir = 'C:\ProgramData\Ragon\public-web'
$ssh = 'C:\Windows\System32\OpenSSH\ssh.exe'
if (-not (Test-Path -LiteralPath $ssh)) { throw 'the OpenSSH client is not installed' }
$adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')
# One install at a time, taken before anything is read or changed.
$mutex = New-Object System.Threading.Mutex($false, 'Global\ragon-public-web-install')
if (-not $mutex.WaitOne(0)) { throw 'another install of the service is running' }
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
function Assert-Regular($path) {
  if (-not (Test-Path -LiteralPath $path)) { return }
  $item = Get-Item -LiteralPath $path -Force
  if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw ('not a regular file: ' + $path) }
}
function Test-Trusted($path) {
  # Trusted only when protected, owned by the administrators, with explicit Allow entries
  # for the administrators and, read-only, the exact service SID: nothing else.
  $acl = Get-Acl -LiteralPath $path
  if (-not $acl.AreAccessRulesProtected) { return $false }
  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value) { return $false }
  foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
    if ($ace.IsInherited -or $ace.AccessControlType -ne 'Allow') { return $false }
    $sid = $ace.IdentityReference.Value
    if ($sid -eq $adminSid.Value) { continue }
    if ($sid -ne $serviceSid) { return $false }
    if (([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0) { return $false }
  }
  return $true
}
function Test-NoForeignWrite($path) {
  # A file that is not ours yet (known_hosts): administrator-owned, and no principal but
  # the administrators and SYSTEM may write, change rights or take ownership.
  $acl = Get-Acl -LiteralPath $path
  if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value) { return $false }
  foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
    if ($ace.AccessControlType -ne 'Allow') { continue }
    $sid = $ace.IdentityReference.Value
    if ($sid -eq $adminSid.Value -or $sid -eq 'S-1-5-18') { continue }
    if (([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0) { return $false }
  }
  return $true
}
function Get-PubBody($text) { return (($text -split '\s+')[0..1] -join ' ') }
$key = Join-Path $dir 'tunnel_ed25519'
$pub = $key + '.pub'
$hosts = Join-Path $dir 'known_hosts'
$record = Join-Path $dir 'service.json'
$madeKey = $false
$created = $false
$rollback = {
  $left = @()
  if ($created -and (Get-Service -Name $name -ErrorAction SilentlyContinue)) {
    Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { $left += 'the service' }
  }
  if ($madeKey) {
    Remove-Item -LiteralPath $key, $pub -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $key) { $left += 'the key' }
  }
  if ($left.Count) { Write-Warning ('rollback left ' + ($left -join ' and ')) }
}
try {
  # Checked again under the mutex: a conflicting install that finished meanwhile is seen.
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw 'the service exists; uninstall it first' }
  # The directory is locked and read back (owner, protection, the one entry) before
  # anything secret is put in it; explicit entries of an earlier directory are replaced.
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
  if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'the state directory is a link' }
  Lock-Path $dir $true
  Assert-Exact $dir
  Assert-Regular $key
  Assert-Regular $pub
  Assert-Regular $hosts
  Assert-Regular $record
  $keygen = Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe'
  if ((Test-Path -LiteralPath $key) -and -not (Test-Trusted $key)) {
    # Confidentiality is uncertain: the old key must be revoked at the relay first. It is
    # deleted only when the operator confirms that, by its fingerprint; else nothing changes.
    $old = (& $keygen -l -f $key)
    if ($LASTEXITCODE -ne 0 -or -not $old) { throw 'cannot read the old key; revoke it, delete it by hand' }
    $fingerprint = ($old -split '\s+')[1]
    if ($ConfirmRevoked -cne $fingerprint) {
      throw ('the existing key is not trusted; revoke ' + $fingerprint + ' at the relay, then run again with -ConfirmRevoked ' + $fingerprint)
    }
    Remove-Item -LiteralPath $key -Force -ErrorAction Stop
    if (Test-Path -LiteralPath $pub) { Remove-Item -LiteralPath $pub -Force -ErrorAction Stop }
  }
  if (-not (Test-Path -LiteralPath $key)) {
    $madeKey = $true
    & $keygen -q -t ed25519 -N '' -C ragon-public-web -f $key
    if ($LASTEXITCODE -ne 0) { throw 'ssh-keygen failed' }
  }
  Lock-Path $key $false
  Assert-Exact $key
  # The public key must be this private key's: it is rewritten from the private key when it
  # is missing, differs, or is not protected.
  $derived = (& $keygen -y -f $key)
  if ($LASTEXITCODE -ne 0 -or -not $derived) { throw 'ssh-keygen -y failed' }
  $derivedBody = Get-PubBody ($derived -join ' ')
  if (-not (Test-Path -LiteralPath $pub) -or (Get-PubBody (Get-Content -LiteralPath $pub -Raw)) -cne $derivedBody -or -not (Test-Trusted $pub)) {
    if (Test-Path -LiteralPath $pub) { Remove-Item -LiteralPath $pub -Force -ErrorAction Stop }
    Set-Content -LiteralPath $pub -Value ($derivedBody + ' ragon-public-web') -Encoding ascii
  }
  Lock-Path $pub $false
  Assert-Exact $pub
  # known_hosts pins the relay: refused when anyone but the administrators can write it.
  if (Test-Path -LiteralPath $hosts) {
    if (-not (Test-NoForeignWrite $hosts)) { throw 'known_hosts is writable by others or not owned by the administrators' }
    Lock-Path $hosts $false
    Assert-Exact $hosts
  }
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
  if (Test-Path -LiteralPath $record) { Remove-Item -LiteralPath $record -Force -ErrorAction Stop }
  Set-Content -LiteralPath $record -Value $config -Encoding ascii
  Lock-Path $record $false
  Assert-Exact $record
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) { throw 'the service appeared during the install' }
  # The service: automatic start (boot), the virtual account, no extra privileges.
  $bin = '"C:\Program Files\Ragon\ragon.exe" web public-service --config "C:\ProgramData\Ragon\public-web\service.json"'
  $empty = New-Object System.Security.SecureString
  $credential = New-Object System.Management.Automation.PSCredential($account, $empty)
  New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' -StartupType Automatic -Credential $credential | Out-Null
  $created = $true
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
  & icacls.exe $record /grant:r 'NT SERVICE\ragon-public-web:(R)'
  if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the record' }
  if (Test-Path -LiteralPath $hosts) {
    & icacls.exe $hosts /grant:r 'NT SERVICE\ragon-public-web:(R)'
    if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting known_hosts' }
  }
  # Fail closed: read every protected path back (owner, protection, explicit entries, the
  # administrators and the exact service SID read-only); a failure removes the service and
  # a key made here. The service does not start before this passes.
  $checked = @($dir, $key, $pub, $record)
  if (Test-Path -LiteralPath $hosts) { $checked += $hosts }
  foreach ($item in $checked) {
    if (-not (Test-Trusted $item)) { throw ('unexpected access or owner on ' + $item) }
  }
  Start-Service -Name $name
  if ((Get-Service -Name $name).Status -ne 'Running') { throw 'the service did not start' }
} catch {
  & $rollback
  throw
} finally {
  $mutex.ReleaseMutex()
}
Write-Output 'ragon-public-web-ready'
Write-Output (Get-Content -LiteralPath ($key + '.pub'))
