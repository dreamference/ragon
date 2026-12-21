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
# The directory is locked before anything secret is put in it.
New-Item -ItemType Directory -Force -Path $dir | Out-Null
& icacls.exe $dir /inheritance:r /grant:r '*S-1-5-32-544:(OI)(CI)(F)'
if ($LASTEXITCODE -ne 0) { throw 'icacls failed on the state directory' }
$key = Join-Path $dir 'tunnel_ed25519'
if (-not (Test-Path -LiteralPath $key)) {
  & (Join-Path (Split-Path -Parent $ssh) 'ssh-keygen.exe') -q -t ed25519 -N '' -C ragon-public-web -f $key
  if ($LASTEXITCODE -ne 0) { throw 'ssh-keygen failed' }
}
& icacls.exe $key /inheritance:r /grant:r '*S-1-5-32-544:(F)'
if ($LASTEXITCODE -ne 0) { throw 'icacls failed on the key' }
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
$bin = '"C:\Program Files\Ragon\ragon.exe" server public-service --config "C:\ProgramData\Ragon\public-web\service.json"'
$empty = New-Object System.Security.SecureString
$credential = New-Object System.Management.Automation.PSCredential($account, $empty)
New-Service -Name $name -BinaryPathName $bin -DisplayName 'Ragon public web page' -StartupType Automatic -Credential $credential | Out-Null
& sc.exe sidtype $name unrestricted | Out-Null
& sc.exe privs $name SeChangeNotifyPrivilege | Out-Null
& sc.exe failure $name reset= 86400 actions= restart/10000/restart/10000/restart/60000 | Out-Null
# The virtual account exists once the service does: only then is it granted its rights.
& icacls.exe $dir /grant:r 'NT SERVICE\ragon-public-web:(OI)(CI)(RX)'
if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the directory' }
& icacls.exe $key /grant:r 'NT SERVICE\ragon-public-web:(R)'
if ($LASTEXITCODE -ne 0) { throw 'icacls failed granting the key' }
# Fail closed: read the rights back; anyone but the service account and the administrators
# on the key or the directory removes the service again.
$allowed = @($account, 'BUILTIN\Administrators')
foreach ($item in @($dir, $key)) {
  foreach ($ace in (Get-Acl -LiteralPath $item).Access) {
    if ($ace.IsInherited -or ($allowed -notcontains $ace.IdentityReference.Value)) {
      & sc.exe delete $name | Out-Null
      throw ('unexpected access on ' + $item + ': ' + $ace.IdentityReference.Value)
    }
  }
}
foreach ($item in @($dir, $key)) {
  if ((Get-Acl -LiteralPath $item).Owner -ne 'BUILTIN\Administrators') {
    & sc.exe delete $name | Out-Null
    throw ('unexpected owner on ' + $item)
  }
}
Start-Service -Name $name
Write-Output 'ragon-public-web-ready'
Write-Output (Get-Content -LiteralPath ($key + '.pub'))
