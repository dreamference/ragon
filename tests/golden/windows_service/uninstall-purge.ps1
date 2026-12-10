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
  $marker = Join-Path $dir 'service.json'
  if (-not (Test-Path -LiteralPath $marker) -or ((Get-Content -LiteralPath $marker -Raw) -notmatch '"service": "ragon-public-web"')) {
    throw 'the directory is not this service state; nothing was removed'
  }
  $failed = @()
  foreach ($file in @('tunnel_ed25519', 'tunnel_ed25519.pub', 'known_hosts', 'service.json')) {
    $path = Join-Path $dir $file
    if (Test-Path -LiteralPath $path) {
      try { Remove-Item -LiteralPath $path -Force -ErrorAction Stop }
      catch { $failed += $file }
    }
  }
  if ($failed.Count) { throw ('could not remove: ' + ($failed -join ', ')) }
  if (@(Get-ChildItem -LiteralPath $dir -Force).Count -gt 0) {
    throw 'other files remain in the state directory; left in place'
  }
  Remove-Item -LiteralPath $dir -Force -ErrorAction Stop
}
Write-Output 'ragon-public-web-removed'
