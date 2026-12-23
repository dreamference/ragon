# The release supplies a base64-encoded password-protected code-signing PFX and its password.
[CmdletBinding(DefaultParameterSetName = 'Directory')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Directory')]
    [string] $Directory,
    [Parameter(Mandatory, ParameterSetName = 'File')]
    [string] $FilePath,
    [switch] $VerifyOnly
)

$ErrorActionPreference = 'Stop'
if (-not $env:WINDOWS_SIGNING_PFX -and -not $env:WINDOWS_SIGNING_PASSWORD) {
    Write-Output '::notice::Windows signing credentials are absent. This build is unsigned.'
    return
}
if (-not $env:WINDOWS_SIGNING_PFX -or -not $env:WINDOWS_SIGNING_PASSWORD) {
    throw 'Windows signing requires both WINDOWS_SIGNING_PFX and WINDOWS_SIGNING_PASSWORD.'
}

$programs = if ($PSCmdlet.ParameterSetName -eq 'Directory') {
    Get-ChildItem -LiteralPath $Directory -Filter '*.exe' -File -Recurse
} else {
    Get-Item -LiteralPath $FilePath
}
if (-not $programs) { throw 'No Windows programs found to sign or verify.' }

try {
    $pfx = [Convert]::FromBase64String($env:WINDOWS_SIGNING_PFX)
    $certificate = [Security.Cryptography.X509Certificates.X509Certificate2]::new(
        $pfx, $env:WINDOWS_SIGNING_PASSWORD,
        [Security.Cryptography.X509Certificates.X509KeyStorageFlags]::EphemeralKeySet
    )
} catch {
    throw 'Could not load the Windows signing certificate. Check the PFX and password.'
} finally {
    if ($pfx) { [Array]::Clear($pfx, 0, $pfx.Length) }
}

try {
    if (-not $certificate.HasPrivateKey) { throw 'The Windows signing certificate has no private key.' }
    foreach ($program in $programs) {
        if (-not $VerifyOnly) {
            $options = @{
                LiteralPath = $program.FullName
                Certificate = $certificate
                HashAlgorithm = 'SHA256'
                IncludeChain = 'NotRoot'
            }
            if ($env:WINDOWS_SIGNING_TIMESTAMP_URL) {
                $options.TimestampServer = $env:WINDOWS_SIGNING_TIMESTAMP_URL
            }
            Set-AuthenticodeSignature @options | Out-Null
        }
        $signature = Get-AuthenticodeSignature -LiteralPath $program.FullName
        if ($signature.Status -ne 'Valid') {
            throw "Authenticode verification failed for $($program.Name): $($signature.Status)."
        }
        if ($signature.SignerCertificate.Thumbprint -ne $certificate.Thumbprint) {
            throw "Unexpected Authenticode signer for $($program.Name)."
        }
        if ($env:WINDOWS_SIGNING_TIMESTAMP_URL -and -not $signature.TimeStamperCertificate) {
            throw "Authenticode timestamp missing for $($program.Name)."
        }
        Write-Output "Authenticode Valid: $($program.Name) ($($signature.SignerCertificate.Subject))"
    }
} finally {
    $certificate.Dispose()
}
