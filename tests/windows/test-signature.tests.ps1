# The installer's Test-Signature with the real ssh-keygen of Windows, on a file Lock-File holds open
# as the install does (#4889). Both functions are taken from install.ps1 as they stand.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\test-signature.tests.ps1
#
# It works in a new folder under TEMP, with a key made for this run. No elevation, no Pester.
param([string]$Script)
$ErrorActionPreference = "Stop"
if (-not $Script) { $Script = Join-Path $PSScriptRoot "..\..\install.ps1" }

function Check([string]$Name, $Actual, $Expected) {
    if ("$Actual" -cne "$Expected") { throw "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" }
    Write-Host "ok   $Name"
}

$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
$Pieces = @($Tree.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -in "Test-Signature", "Lock-File"
} | ForEach-Object { $_.Extent.Text })
Check "install.ps1 has the functions under test" $Pieces.Count 2
Invoke-Expression ($Pieces -join "`n")

$Keygen = if ($env:SystemRoot) { Join-Path $env:SystemRoot "System32\OpenSSH\ssh-keygen.exe" } else { "ssh-keygen" }
$Held = New-Object System.Collections.ArrayList
# A user's TEMP may hold spaces and characters cmd.exe reads as its own.
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon %OS% signature & (" + [guid]::NewGuid().ToString("N") + ") 5%")
New-Item -ItemType Directory -Path $Temp | Out-Null
try {
    $Key = Join-Path $Temp "test-key"
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -t ed25519 -N `"`" -f `"$Key`"" -NoNewWindow -Wait -PassThru
    Check "a key for this run" $Process.ExitCode 0
    $Signers = Join-Path $Temp "signers"
    [IO.File]::WriteAllText($Signers, "ragon-release " + [IO.File]::ReadAllText("$Key.pub").Trim() + "`n")
    # About the size of a release's own SHA256SUMS.
    $Sums = Join-Path $Temp "SHA256SUMS"
    [IO.File]::WriteAllText($Sums, (("0" * 64) + "  a-file`n") * 100)
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -Y sign -f `"$Key`" -n ragon-release `"$Sums`"" -NoNewWindow -Wait -PassThru
    Check "the file is signed" $Process.ExitCode 0
    $Changed = Join-Path $Temp "changed"
    [IO.File]::WriteAllText($Changed, (("1" * 64) + "  a-file`n") * 100)
    $Garbage = Join-Path $Temp "garbage.sig"
    [IO.File]::WriteAllText($Garbage, "no signature`n")
    $Empty = Join-Path $Temp "empty.sig"
    [IO.File]::WriteAllText($Empty, "")

    foreach ($File in $Signers, "$Sums.sig", $Sums, $Changed) { Lock-File $File }
    Check "the signed file, held open, passes" (Test-Signature $Keygen $Signers "ragon-release" "$Sums.sig" $Sums) $true
    Check "a changed file is refused" (Test-Signature $Keygen $Signers "ragon-release" "$Sums.sig" $Changed) $false
    Check "with the reason of ssh-keygen" ($VerifyOutput -match "incorrect signature") $true
    Check "another namespace is refused" (Test-Signature $Keygen $Signers "other" "$Sums.sig" $Sums) $false
    Check "an unreadable signature is refused" (Test-Signature $Keygen $Signers "ragon-release" $Garbage $Sums) $false
    Check "an empty signature is refused" (Test-Signature $Keygen $Signers "ragon-release" $Empty $Sums) $false
    Check "a missing signature is refused" (Test-Signature $Keygen $Signers "ragon-release" "$Temp\none.sig" $Sums) $false
    $Written = try { [IO.File]::AppendAllText($Sums, "x"); $true } catch { $false }
    Check "nobody can write the file that was checked" $Written $false

    # The ssh-keygen of Windows never returns for a signed file over 8192 bytes (#5370).
    $Long = Join-Path $Temp "long"
    [IO.File]::WriteAllText($Long, (("0" * 64) + "  a-file`n") * 400)
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -Y sign -f `"$Key`" -n ragon-release `"$Long`"" -NoNewWindow -Wait -PassThru
    Check "a list of $((Get-Item -LiteralPath $Long).Length) bytes is signed" $Process.ExitCode 0
    $LongChanged = Join-Path $Temp "long-changed"
    [IO.File]::WriteAllText($LongChanged, [IO.File]::ReadAllText($Long) + "x")
    foreach ($File in $Long, $LongChanged) { Lock-File $File }
    Check "the long list passes" (Test-Signature $Keygen $Signers "ragon-release" "$Long.sig" $Long) $true
    Check "the long list, changed at its end, is refused" (Test-Signature $Keygen $Signers "ragon-release" "$Long.sig" $LongChanged) $false
} finally {
    foreach ($Stream in $Held) { $Stream.Dispose() }
    Remove-Item -LiteralPath $Temp -Recurse -Force
}
Write-Host "Signature checks passed."
