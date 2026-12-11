# The caller runs this script inside the account that owns the distribution.
param([ValidateSet("Verify", "Unregister", "Terminate")][string]$Operation,
      [string]$Name, [string]$Directory, [string]$Sid, [string]$Registration)

function Find-Registration([string]$OwnerSid, [string]$DistroName, [string]$InstallDir) {
    if ($OwnerSid -notmatch '^S-1-(\d+-)+\d+$') { throw "missing account SID" }
    $Hive = "Registry::HKEY_USERS\$OwnerSid"
    Get-Item -LiteralPath $Hive -ErrorAction Stop | Out-Null
    $Key = "$Hive\Software\Microsoft\Windows\CurrentVersion\Lxss"
    if (-not (Test-Path -LiteralPath $Key -ErrorAction Stop)) { return }
    $Entries = @(Get-ChildItem -LiteralPath $Key -ErrorAction Stop | Select-Object -First 257)
    if ($Entries.Count -gt 256) { throw "WSL registration inventory exceeds limit" }
    $Found = $null
    foreach ($Entry in $Entries) {
        $Info = Get-ItemProperty -LiteralPath $Entry.PSPath -ErrorAction Stop
        $Path = [string]$Info.BasePath
        if ($Path.StartsWith('\\?\')) { $Path = $Path.Substring(4) }
        if ($Info.DistributionName -ne $DistroName) {
            if ($Path.TrimEnd('\') -eq $InstallDir) { throw "installation directory used by another distribution" }
            continue
        }
        if ($Found -or $Info.Version -ne 2 -or $Path.TrimEnd('\') -ne $InstallDir -or
            $Entry.PSChildName -notmatch '^\{[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\}$') {
            throw "ambiguous or foreign WSL registration for $DistroName"
        }
        $Found = $Entry.PSChildName
    }
    $Found
}

function Assert-InstallPath([string]$InstallDir) {
    foreach ($Path in $InstallDir,([IO.Path]::Combine($InstallDir, 'ext4.vhdx'))) {
        $Item = Get-Item -LiteralPath $Path -Force -ErrorAction Stop
        if ($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "redirected WSL installation" }
    }
}
function Current-Sid { [Security.Principal.WindowsIdentity]::GetCurrent().User.Value }

function Invoke-DistroOperation {
    $Me = Current-Sid
    if ($Me -ne $Sid) { throw "WSL operation running as another account" }
    Assert-InstallPath $Directory
    $Current = Find-Registration $Me $Name $Directory
    if (-not $Current -or ($Registration -and $Current -ne $Registration)) { throw "WSL registration changed" }
    if ($Operation -ne 'Verify' -and -not $Registration) { throw 'missing recorded registration' }
    switch ($Operation) {
        'Verify' { return }
        'Unregister' {
            & wsl.exe --unregister $Name
        }
        'Terminate' { & wsl.exe --terminate $Name }
    }
    if ($LASTEXITCODE -ne 0) { throw "WSL operation failed (exit $LASTEXITCODE)" }
}
if ($MyInvocation.InvocationName -ne '.') {
    $ErrorActionPreference = 'Stop'
    Invoke-DistroOperation
}
