# What install.ps1 refuses and what its parameters leave alone (tracker #1018, #1019, #1020): the real
# script, in a Windows PowerShell 5.1 of its own, against a signed stand-in release
# (signed-release.ps1). Every refusal must leave nothing installed, and the same release untouched
# must install, or the refusals prove nothing.
#
# The user's PATH is the one thing changed outside the temporary folder; it is put back at the end.
. (Join-Path $PSScriptRoot "signed-release.ps1")
$EnvKey = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
$NoExpand = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
$HadPath = $EnvKey.GetValueNames() -contains "Path"
$SavedPath = $EnvKey.GetValue("Path", $null, $NoExpand)
$SavedKind = if ($HadPath) { $EnvKey.GetValueKind("Path") } else { $null }

function Assert-UserPath([string]$Value, [string]$What) {
    $Now = [string]$EnvKey.GetValue("Path", "", $NoExpand)
    Assert-True ($Now -ceq $Value) "$What (got $Now)"
    $Kind = $EnvKey.GetValueKind("Path")
    Assert-True ($Kind -eq [Microsoft.Win32.RegistryValueKind]::ExpandString) "the PATH value is still REG_EXPAND_SZ (got $Kind)"
}

try {
    Open-StandIn
    Start-ReleaseServer
    $Sums = Join-Path $Release "SHA256SUMS"
    $Signature = Join-Path $Release "SHA256SUMS.sig"

    # -- what a download may not be (#693) -------------------------------------------------------

    Write-Host "The latest release, unsigned"
    Reset-Release
    Remove-Item -LiteralPath $Signature
    Assert-Refused (Invoke-Install "-NoPath") "ERROR: the latest release ($Tag) is not signed (it has no SHA256SUMS.sig); nothing was installed."

    Write-Host "The latest release, its programs and their checksums swapped after it was signed"
    Reset-Release
    Set-ClientAssets $Damaged
    Assert-Refused (Invoke-Install "-NoPath") "ERROR: $SumsName does not match its checksum in SHA256SUMS; nothing was installed."

    Write-Host "The latest release, untouched"
    Reset-Release
    Assert-Installed (Invoke-Install "-NoPath")
    Assert-SetupRan
    Remove-Installed

    # -- what the parameters do (#696) -----------------------------------------------------------

    Write-Host "-NoPath leaves the user's PATH alone; without it the folder is added"
    $Fresh = "%USERPROFILE%\AppData\Local\Microsoft\WindowsApps"
    $EnvKey.SetValue("Path", $Fresh, [Microsoft.Win32.RegistryValueKind]::ExpandString)
    Assert-Installed (Invoke-Install "-NoApp -NoPath")
    Assert-UserPath $Fresh "the user's PATH is as it was"
    Assert-Installed (Invoke-Install "-NoApp")
    Assert-UserPath "$Fresh;$env:RAGON_INSTALL_DIR" "the install folder is on the user's PATH"
    Remove-Installed

    Write-Host "-NoApp neither fetches nor runs the Setup exe"
    $Seen = (Get-Requests).Count
    Assert-Installed (Invoke-Install "-NoPath -NoApp")
    $Asked = @(Get-Requests | Select-Object -Skip $Seen)
    Assert-True (@($Asked -match "/assets/ragon-$Target\.gz ").Count -eq 1) "the server logged the client's download"
    Assert-True (@($Asked -match "Ragon-Setup").Count -eq 0) "the server was never asked for the Setup exe"
    Assert-True (-not (Test-Path -LiteralPath $Ran)) "the Setup exe was not run"
    Assert-True (-not (Test-Path -LiteralPath (Join-Path $Prefix "desktop-app"))) "no app is recorded"
    Remove-Installed

    foreach ($Switch in @("-Uninstall", "-RemoveData")) {
        Write-Host "$Switch without -Role node"
        $Seen = (Get-Requests).Count
        Assert-Refused (Invoke-Install "-NoPath $Switch") "ERROR: -Uninstall, -RemoveData and -UndoSsh belong to -Role node."
        Assert-True ((Get-Requests).Count -eq $Seen) "the server was not asked for anything"
    }

    Write-Host "Windows 10 (a copy of the installer that sees build 19045)"
    $Text = [IO.File]::ReadAllText($Installer)
    $Real = '$Build = [Environment]::OSVersion.Version.Build'
    Assert-True (($Text.Split("`n") | Where-Object { $_.Trim() -ceq $Real }).Count -eq 1) "install.ps1 reads the build in one place"
    $Windows10 = Join-Path $Keys "install-19045.ps1"
    [IO.File]::WriteAllText($Windows10, $Text.Replace($Real, '$Build = 19045'))
    Assert-Refused (Invoke-Install "-NoPath" $Windows10) "ERROR: Ragon needs Windows 11 (build 22000 or later); this is build 19045."

    # -- -Source, with no server to ask (#695) ---------------------------------------------------

    Stop-ReleaseServer
    $Offline = "-Source `"$Release`" -Version $Tag -NoPath"

    Write-Host "-Source with a damaged archive"
    $Archive = Join-Path $Release "ragon-$Target.gz"
    [IO.File]::WriteAllBytes($Archive, [IO.File]::ReadAllBytes($Archive) + [byte[]](0x21))
    Assert-Refused (Invoke-Install $Offline) "ERROR: ragon-$Target.gz does not match its checksum; nothing was installed."

    Write-Host "-Source with SHA256SUMS changed after it was signed"
    Reset-Release
    [IO.File]::AppendAllText($Sums, ("0" * 64) + "  injected-after-signing.zip`n")
    Assert-Refused (Invoke-Install $Offline) "ERROR: release $Tag failed its signature check: SHA256SUMS is not signed by Ragon's release key"

    Write-Host "-Source without SHA256SUMS.sig"
    Reset-Release
    Remove-Item -LiteralPath $Signature
    Assert-Refused (Invoke-Install $Offline) "has no SHA256SUMS.sig; an offline install needs the release's signed checksums. Nothing was installed."

    Write-Host "-Source with the untouched release"
    Reset-Release
    Assert-Installed (Invoke-Install $Offline)
    Assert-SetupRan

    Write-Host "install.ps1 refusal and parameter checks passed."
} finally {
    if ($HadPath) { $EnvKey.SetValue("Path", $SavedPath, $SavedKind) } else { $EnvKey.DeleteValue("Path", $false) }
    $EnvKey.Close()
    Close-StandIn
}
