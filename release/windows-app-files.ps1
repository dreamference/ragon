# Lists the files of the packaged Windows app with their SHA-256, after they were signed and before the
# installer is made. The list is a release asset, so the signed SHA256SUMS covers it, and the set-up of
# update rollback compares an installed app with it (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md §7).
# With -Verify it reads a list and checks an installed app instead: the uninstaller is the one file that
# only the installer makes.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $Folder,
    [Parameter(Mandatory)]
    [string] $List,
    [switch] $Verify
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath $Folder).ProviderPath.TrimEnd('\', '/')
$found = @{}
foreach ($file in Get-ChildItem -LiteralPath $root -File -Recurse -Force) {
    $name = $file.FullName.Substring($root.Length + 1).Replace('\', '/')
    $found[$name] = (Get-FileHash -Algorithm SHA256 -LiteralPath $file.FullName).Hash.ToLowerInvariant()
}

if (-not $Verify) {
    foreach ($name in 'Ragon.exe', 'resources/ragon.exe', 'resources/app.version') {
        if (-not $found.ContainsKey($name)) { throw "The packaged app has no $name." }
    }
    $names = [string[]] $found.Keys
    [Array]::Sort($names, [StringComparer]::Ordinal)
    # LF, as sha256sum writes and reads it.
    $text = ($names | ForEach-Object { "$($found[$_])  $_`n" }) -join ''
    [IO.File]::WriteAllText($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($List), $text)
    Write-Output "$($names.Count) files of the app are listed in $(Split-Path -Leaf $List)"
    return
}

$bad = @()
$listed = @{}
foreach ($line in [IO.File]::ReadAllLines((Resolve-Path -LiteralPath $List).ProviderPath)) {
    $digest, $name = $line -split '  ', 2
    $listed[$name] = $true
    if ($found[$name] -ne $digest) { $bad += "not as in the list: $name" }
}
if ($listed.Count -eq 0) { throw "$List lists no file." }
$bad += $found.Keys | Where-Object { -not $listed.ContainsKey($_) -and $_ -ne 'Uninstall Ragon.exe' } |
    ForEach-Object { "not in the list: $_" }
if ($bad) { throw "The installed app differs from its list: $($bad -join '; ')" }
Write-Output "The $($listed.Count) listed files are installed as they were packaged"
