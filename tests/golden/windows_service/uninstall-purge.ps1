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
$files = @('tunnel_ed25519', 'tunnel_ed25519.pub', 'known_hosts')
$record = Join-Path $dir 'service.json'
function Assert-Record {
  if (@(Get-ChildItem -Force -LiteralPath $dir).Count -eq 0) { return }
  $ours = $false
  try {
    $read = Get-Content -Raw -LiteralPath $record | ConvertFrom-Json
    $words = @($read.tunnel)
    $ours = $read.service -eq $name -and $words -contains (Join-Path $dir $files[0]) -and
      $words -contains ('UserKnownHostsFile=' + (Join-Path $dir $files[2]))
  } catch { $ours = $false }
  if (-not $ours) { throw "$dir is not this service's state directory; nothing was removed" }
}
try {
  $there = Test-Path -LiteralPath $dir
  if ($there) {
    Assert-Parents
    Assert-Closed
    Assert-Record
  }
  if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
    Stop-Service -Name $name -Force
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
  }
  if ($there) {
    $left = @()
    foreach ($file in $files) {
      $path = Join-Path $dir $file
      if (Test-Path -LiteralPath $path) {
        try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop } catch { $left += $path }
      }
    }
    if ($left.Count -gt 0) { throw ('could not remove: ' + ($left -join '; ')) }
    # The configuration goes last: while it is there, the purge can be run again.
    $others = @(Get-ChildItem -Force -LiteralPath $dir | Where-Object { $_.Name -ne 'service.json' })
    if ($others.Count -gt 0) {
      throw ('the key is gone; files the service did not make stay: ' + ($others.Name -join '; '))
    }
    if (Test-Path -LiteralPath $record) { Remove-Item -LiteralPath $record -Force }
    Remove-Item -LiteralPath $dir -Force
  }
} finally { $mutex.ReleaseMutex() }
Write-Output 'ragon-public-web-purged'
