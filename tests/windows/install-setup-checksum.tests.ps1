# The desktop app's installer is checked before anything is installed: the real install.ps1, in a
# Windows PowerShell 5.1 of its own, against a signed stand-in release served over HTTP
# (signed-release.ps1). A Setup exe that changed after the release was signed, or that the signed
# SHA256SUMS does not list, must end the install with an error and leave nothing behind; the same
# release with the right file must install, or the refusals prove nothing.
#
# Writes only under a temporary folder: -NoPath and -NoSandbox keep the user's PATH, the sandbox
# accounts and the firewall as they are.
. (Join-Path $PSScriptRoot "signed-release.ps1")
$Arguments = "-Version $Tag -NoPath"
$Mismatch = "ERROR: $SetupName does not match its checksum; nothing was installed."

try {
    Open-StandIn
    Start-ReleaseServer

    Write-Host "A damaged Setup exe, first install"
    Reset-Release
    [IO.File]::WriteAllBytes($Setup, $Damaged)
    Assert-Refused (Invoke-Install $Arguments) $Mismatch
    Assert-True (Test-Said "downloading $SetupName") "it got as far as the Setup exe"

    Write-Host "The same release with the right Setup exe"
    Copy-Item -Force -LiteralPath $Program -Destination $Setup
    Assert-Installed (Invoke-Install $Arguments)
    Assert-SetupRan
    # -NoSandbox (Invoke-Install always passes it): said, and no sandbox setup or firewall rule.
    Assert-True (Test-Said "Skipped the Windows sandbox (-NoSandbox): commands will run without one.") "-NoSandbox says the sandbox is skipped"
    Assert-True (-not ((Get-Content -Raw -LiteralPath $Ran) -match "sandbox setup")) "-NoSandbox runs no sandbox setup"
    $Rules = @(Get-NetFirewallApplicationFilter -All | Where-Object { [string]$_.Program -like "$Prefix*" })
    Assert-True ($Rules.Count -eq 0) "-NoSandbox adds no firewall rule for the installed programs"
    Assert-True (Test-Path -LiteralPath (Join-Path $Prefix "desktop-app")) "the app's record is written"

    Write-Host "A damaged Setup exe over that install"
    $Before = Get-Installed
    [IO.File]::WriteAllBytes($Setup, $Damaged)
    Assert-Refused (Invoke-Install $Arguments) $Mismatch $Before
    Assert-True (Test-Said "downloading $SetupName") "it got as far as the Setup exe"

    Write-Host "A Setup exe the signed SHA256SUMS does not list"
    Remove-Item -LiteralPath $Setup
    New-SignedRelease
    Copy-Item -LiteralPath $Program -Destination $Setup
    Assert-Refused (Invoke-Install $Arguments) "ERROR: SHA256SUMS has no checksum for $SetupName; nothing was installed." $Before

    Write-Host "Desktop app checksum checks passed."
} finally {
    Close-StandIn
}
