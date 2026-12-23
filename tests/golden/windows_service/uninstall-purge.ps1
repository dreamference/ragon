$ErrorActionPreference = 'Stop'
$name = 'ragon-public-web'
$dir = 'C:\ProgramData\Ragon\public-web'
if (Get-Service -Name $name -ErrorAction SilentlyContinue) {
  Stop-Service -Name $name -Force -ErrorAction SilentlyContinue
  & sc.exe delete $name | Out-Null
  if ($LASTEXITCODE -ne 0) { throw 'sc.exe delete failed' }
}
Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
Write-Output 'ragon-public-web-removed'
