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
} finally { $mutex.ReleaseMutex() }
Write-Output 'ragon-public-web-removed'
