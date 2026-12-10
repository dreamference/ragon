$ErrorActionPreference = 'Stop'
$name = 'ragon-public-web'
$dir = 'C:\ProgramData\Ragon\public-web'
# One install or uninstall at a time (the install's mutex).
$mutex = New-Object System.Threading.Mutex($false, 'Global\ragon-public-web-install')
if (-not $mutex.WaitOne(0)) { throw 'an install or uninstall of the service is running' }
try {
if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
  Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
  & sc.exe delete $name | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
}
# Only the files this service made are removed; anything else keeps the directory.
if (Test-Path -LiteralPath $dir) {
  if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'the state directory is a link' }
  $adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')
  $serviceSid = 'S-1-5-80-2574363615-3595169240-614419140-3471976237-1919250439'
  $readMask = 1179817
  function Assert-Acl($path) {
    # Protected, administrator-owned, explicit Allow entries only: the administrators and
    # the exact service SID, read-only. The install set exactly this; anything else is
    # not what the install made, and nothing is trusted or removed.
    $acl = Get-Acl -LiteralPath $path
    if (-not $acl.AreAccessRulesProtected) { throw ('inherited rights on ' + $path) }
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value) { throw ('not owned by the administrators: ' + $path) }
    foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
      $who = $ace.IdentityReference.Value
      if ($ace.IsInherited -or $ace.AccessControlType -ne 'Allow') { throw ('unexpected access on ' + $path + ': ' + $who) }
      if ($who -eq $adminSid.Value) { continue }
      if ($who -ne $serviceSid -or ([int]$ace.FileSystemRights -band (-bnot $readMask)) -ne 0) { throw ('unexpected access on ' + $path + ': ' + $who) }
    }
  }
  function Assert-Ours($path) {
    $item = Get-Item -LiteralPath $path -Force
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw ('not a regular file: ' + $path) }
    Assert-Acl $path
  }
  # The directory itself must be the protected one the install made.
  Assert-Acl $dir
  # The record is trusted only when it is a protected, administrator-owned regular
  # file whose JSON names this service and this directory's key and known_hosts.
  $marker = Join-Path $dir 'service.json'
  if (-not (Test-Path -LiteralPath $marker)) {
    throw 'the directory is not this service state; nothing was removed'
  }
  Assert-Ours $marker
  try { $record = Get-Content -LiteralPath $marker -Raw | ConvertFrom-Json }
  catch { throw 'the directory is not this service state; nothing was removed' }
  if ($record.service -ne $name -or @($record.tunnel) -notcontains (Join-Path $dir 'tunnel_ed25519') -or @($record.tunnel) -notcontains ('UserKnownHostsFile=' + (Join-Path $dir 'known_hosts'))) {
    throw 'the directory is not this service state; nothing was removed'
  }
  $present = @()
  foreach ($file in @('tunnel_ed25519', 'tunnel_ed25519.pub', 'known_hosts')) {
    $path = Join-Path $dir $file
    if (Test-Path -LiteralPath $path) { Assert-Ours $path; $present += $path }
  }
  $failed = @()
  foreach ($path in $present) {
    try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop }
    catch { $failed += (Split-Path -Leaf $path) }
  }
  # The record goes last and only when every other removal worked, so a retry
  # still finds it.
  if ($failed.Count) { throw ('could not remove: ' + ($failed -join ', ')) }
  $others = @(Get-ChildItem -LiteralPath $dir -Force | Where-Object { $_.FullName -ne $marker })
  if ($others.Count -gt 0) {
    throw 'other files remain in the state directory; left in place'
  }
  try { Remove-Item -LiteralPath $marker -Force -ErrorAction Stop }
  catch { throw 'could not remove: service.json' }
  Remove-Item -LiteralPath $dir -Force -ErrorAction Stop
}
} finally { $mutex.ReleaseMutex() }
Write-Output 'ragon-public-web-removed'
