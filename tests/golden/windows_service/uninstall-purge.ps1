$ErrorActionPreference = 'Stop'
$name = 'ragon-public-web'
$dir = 'C:\ProgramData\Ragon\public-web'
if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
  Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
  & sc.exe delete $name | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
}
# Only the files this service made are removed; anything else keeps the directory.
if (Test-Path -LiteralPath $dir) {
  if ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'the state directory is a link' }
  $adminSid = New-Object Security.Principal.SecurityIdentifier('S-1-5-32-544')
  function Assert-Ours($path) {
    $item = Get-Item -LiteralPath $path -Force
    if ($item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw ('not a regular file: ' + $path) }
    $acl = Get-Acl -LiteralPath $path
    if ($acl.GetOwner([Security.Principal.SecurityIdentifier]).Value -ne $adminSid.Value) { throw ('not owned by the administrators: ' + $path) }
    foreach ($ace in $acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier])) {
      $who = $ace.IdentityReference.Value
      if ($ace.AccessControlType -ne 'Allow' -or ($who -ne $adminSid.Value -and $who -notlike 'S-1-5-80-*')) { throw ('unexpected access on ' + $path + ': ' + $who) }
    }
  }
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
Write-Output 'ragon-public-web-removed'
