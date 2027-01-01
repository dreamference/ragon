# install.ps1 installs a signed release and refuses every other one (#4889): the real script, under
# Windows PowerShell 5.1 and under PowerShell 7, against a signed stand-in release in a folder
# (signed-release.ps1). The untouched release must install, or the refusals prove nothing. Each time as
# a release with the signed digest of SHA256SUMS and as an older one without it (#5370).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\install-signature.tests.ps1
#
# Writes only under a temporary folder: no server, no elevation, PATH stays as it is.
param([string]$Python = "python")
. (Join-Path $PSScriptRoot "signed-release.ps1")
$Arguments = "-Source `"$Release`" -Version $Tag -NoPath -NoApp"
$Sums = Join-Path $Release "SHA256SUMS"
$NewKey = Join-Path $Release "release-key-transition.pub"
$OtherKeys = Join-Path $Temp "other-keys"
$NotSigned = "ERROR: release $Tag failed its signature check: SHA256SUMS is not signed by Ragon's release key"

# The stand-in release signed again, without its digest when this round is an older release's.
function Set-Signature([string]$By) {
    & $Python (Join-Path $Root ".github\scripts\sign_fake_release.py") $Release $By
    if ($LASTEXITCODE -ne 0) { throw "signing the release failed" }
    if ($Older) { Remove-Item -LiteralPath "$Sums.digest", "$Sums.digest.sig" }
}
function New-SignedRelease { Set-Signature $Keys }

# The release again, its SHA256SUMS signed with a key this installer does not know.
function Set-OtherSignature {
    Set-Signature $OtherKeys
}

# The other key as the release's new key, endorsed with the key in the folder $By.
function Set-NewKey([string]$By) {
    Copy-Item -Force -LiteralPath (Join-Path $OtherKeys "release-key.pub") -Destination $NewKey
    Remove-Item -LiteralPath "$NewKey.sig" -ErrorAction SilentlyContinue
    & ssh-keygen -q -Y sign -f (Join-Path $By "release-key") -n ragon-release-key $NewKey
    if ($LASTEXITCODE -ne 0) { throw "endorsing the new key failed" }
    Set-OtherSignature
}

try {
    Open-StandIn
    $Shells = $PowerShell, (Get-Command pwsh -CommandType Application | Select-Object -First 1).Path
    foreach ($Round in 0..3) {
        $PowerShell = $Shells[$Round % 2]
        $Older = $Round -ge 2
        # The signature that decides.
        $Signature = if ($Older) { "$Sums.sig" } else { "$Sums.digest.sig" }
        Write-Host "== $PowerShell, $(if ($Older) { 'a release without the digest' } else { 'a release with the digest' })"

        Write-Host "The untouched release"
        Reset-Release
        Assert-Installed (Invoke-Install $Arguments)
        Remove-Installed

        Write-Host "The untouched release under a TEMP with square brackets"
        $BracketTemp = Join-Path $Temp "Temp[QA]"
        [IO.Directory]::CreateDirectory($BracketTemp) | Out-Null
        $env:TEMP = $BracketTemp
        $env:TMP = $BracketTemp
        try {
            Assert-Installed (Invoke-Install $Arguments)
            Remove-Installed
        } finally {
            $env:TEMP = $ChildTemp
            $env:TMP = $ChildTemp
        }

        Write-Host "SHA256SUMS changed after it was signed"
        [IO.File]::AppendAllText($Sums, ("0" * 64) + "  injected-after-signing.zip`n")
        Assert-Refused (Invoke-Install $Arguments) $NotSigned

        Write-Host "Signed with another key"
        Set-OtherSignature
        Assert-Refused (Invoke-Install $Arguments) $NotSigned

        Write-Host "A signature nobody can read"
        New-SignedRelease
        [IO.File]::WriteAllText($Signature, "no signature`n")
        Assert-Refused (Invoke-Install $Arguments) $NotSigned

        Write-Host "An empty signature"
        [IO.File]::WriteAllText($Signature, "")
        Assert-Refused (Invoke-Install $Arguments) $NotSigned

        Write-Host "No signature"
        Remove-Item -LiteralPath "$Sums.sig"
        Assert-Refused (Invoke-Install $Arguments) "has no SHA256SUMS.sig; an offline install needs the release's signed checksums. Nothing was installed."

        Write-Host "A new release key that only itself endorses"
        Set-NewKey $OtherKeys
        Assert-Refused (Invoke-Install $Arguments) "ERROR: release $Tag names a new release key that no trusted key has signed; nothing was installed."

        Write-Host "A new release key that the trusted key endorses"
        Set-NewKey $Keys
        Assert-Installed (Invoke-Install $Arguments)
        Remove-Installed
        Remove-Item -LiteralPath $NewKey, "$NewKey.sig"
    }
    Write-Host "Installer signature checks passed."
} finally {
    Close-StandIn
}
