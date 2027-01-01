# The installer's check of the release signature with the real ssh-keygen of Windows, on files Lock-File
# holds open as the install does (#4889). The functions, and the block that calls them, are taken from
# install.ps1 as they stand.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\test-signature.tests.ps1
#
# It works in a new folder under TEMP, with a key made for this run. No elevation, no Pester.
# On Linux small scripts stand in for cmd.exe, taskkill.exe and ssh-keygen. On both, the check of a
# signed file over 8192 bytes hangs, as it does with some versions of the ssh-keygen of Windows (#5370).
param([string]$Script)
$ErrorActionPreference = "Stop"
if (-not $Script) { $Script = Join-Path $PSScriptRoot "..\..\install.ps1" }

function Check([string]$Name, $Actual, $Expected) {
    if ("$Actual" -cne "$Expected") { throw "FAIL $Name`n   expected: $Expected`n   actual:   $Actual" }
    Write-Host "ok   $Name"
}

$Tokens = $null; $Errors = $null
$Tree = [Management.Automation.Language.Parser]::ParseFile((Resolve-Path $Script).Path, [ref]$Tokens, [ref]$Errors)
$Needed = "Test-Signature", "Lock-File", "Get-Signers", "Read-Sums"
$Pieces = @($Tree.EndBlock.Statements | Where-Object {
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -in ($Needed + "Test-SumsDigest")
})
Check "install.ps1 has the functions under test" @($Pieces | Where-Object { $_.Name -in $Needed }).Count $Needed.Count
# The block that checks a release, from its "is it signed" on.
$Gate = @($Tree.FindAll({ $args[0] -is [Management.Automation.Language.IfStatementAst] -and
    $args[0].Clauses[0].Item1.Extent.Text -eq '$Assets.ContainsKey("SHA256SUMS.sig")' }, $true))
Check "install.ps1 checks the signature in one place" $Gate.Count 1
$Gate = [scriptblock]::Create($Gate[0].Extent.Text)
$Code = ($Pieces | ForEach-Object { $_.Extent.Text }) -join "`n"

$Held = New-Object System.Collections.ArrayList
# A user's TEMP may hold spaces and characters cmd.exe reads as its own.
$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon %OS% signature & (" + [guid]::NewGuid().ToString("N") + ") 5%")
New-Item -ItemType Directory -Path $Temp | Out-Null
if ($env:SystemRoot) {
    $Keygen = Join-Path $env:SystemRoot "System32\OpenSSH\ssh-keygen.exe"
    $Hanging = Join-Path $Temp "hanging.cmd"
    $Loopback = [Net.IPAddress]::Loopback.ToString()
    [IO.File]::WriteAllText($Hanging, "@`"$env:SystemRoot\System32\ping.exe`" -n 600 $Loopback`r`n")
<<<<<<< HEAD
=======
    # Not every ssh-keygen of Windows hangs on a signed file over 8192 bytes (9.5p2 does not): the one
    # that hangs takes its place for such a file, so the result is the same on every PC.
    function Start-Process {
        if ($env:RAGON_VERIFY -match '< "([^"]+)"' -and ([IO.FileInfo]$Matches[1]).Length -gt 8192) {
            $env:RAGON_VERIFY = $env:RAGON_VERIFY.Replace($Keygen, $Hanging)
        }
        Microsoft.PowerShell.Management\Start-Process @args
    }
} else {
    $SystemFolder = Join-Path $Temp "system"
    New-Item -ItemType Directory -Path $SystemFolder | Out-Null
    $Scripts = @{
        "cmd.exe" = 'exec /bin/sh -c "$RAGON_VERIFY"'
        "taskkill.exe" = 'kill -9 $(ps -o pid= --ppid "$2") "$2"'
        "ssh-keygen" = 'case "$*" in *"-Y verify"*) [ "$(stat -Lc %s /dev/stdin)" -le 8192 ] || exec sleep 600 ;; esac; exec ssh-keygen "$@"'
        "hanging" = "exec sleep 600"
    }
    foreach ($Name in $Scripts.Keys) {
        [IO.File]::WriteAllText((Join-Path $SystemFolder $Name), "#!/bin/sh`n$($Scripts[$Name])`n")
        & chmod 755 (Join-Path $SystemFolder $Name)
    }
    $Code = $Code.Replace("[Environment]::SystemDirectory", '$SystemFolder')
    $Keygen = Join-Path $SystemFolder "ssh-keygen"
    $Hanging = Join-Path $SystemFolder "hanging"
}
Invoke-Expression $Code

function New-Key([string]$Path) {
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -t ed25519 -N `"`" -f `"$Path`"" -NoNewWindow -Wait -PassThru
    if ($Process.ExitCode -ne 0) { throw "no key was made" }
}
function Add-Signature([string]$By, [string]$Namespace, [string]$File) {
    Remove-Item -LiteralPath "$File.sig" -ErrorAction SilentlyContinue
    $Process = Start-Process -FilePath $Keygen -ArgumentList "-q -Y sign -f `"$By`" -n $Namespace `"$File`"" -NoNewWindow -Wait -PassThru
    if ($Process.ExitCode -ne 0) { throw "$File was not signed" }
}

# A release folder with $Lines lines in its SHA256SUMS, signed as the release job signs it; with -Older
# as a release from before the digest.
function New-Release([string]$Name, [int]$Lines, [switch]$Older) {
    $Folder = Join-Path $Temp $Name
    New-Item -ItemType Directory -Path $Folder | Out-Null
    $List = Join-Path $Folder "SHA256SUMS"
    [IO.File]::WriteAllText($List, (("0" * 64) + "  a-file`n") * $Lines)
    Add-Signature $Key "ragon-release" $List
    if (-not $Older) { Set-Digest $Folder $List }
    return $Folder
}
function Set-Digest([string]$Folder, [string]$List, [string]$By = $Key, [string]$Namespace = "ragon-release-digest") {
    $Digest = Join-Path $Folder "SHA256SUMS.digest"
    [IO.File]::WriteAllText($Digest, (Get-FileHash -Algorithm SHA256 -LiteralPath $List).Hash.ToLower() + "  SHA256SUMS`n")
    Add-Signature $By $Namespace $Digest
}

# What the installer says of the release in $Folder: nothing when it goes on.
function Find-SshKeygen { return $Keygen }
function Fail([string]$Message) { throw $Message }
function Get-Asset([string]$Name, [switch]$Quiet) {
    Copy-Item -LiteralPath (Join-Path $Folder $Name) -Destination $Work
    return (Join-Path $Work $Name)
}
function Get-Answer([string]$Folder) {
    $Tag = "v9.9.9"; $Version = ""
    $ReleaseKeys = @([IO.File]::ReadAllText("$Key.pub").Trim())
    $Work = Join-Path $Temp ("work " + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $Work | Out-Null
    $Assets = @{}
    foreach ($File in Get-ChildItem -LiteralPath $Folder -File) { $Assets[$File.Name] = $File.FullName }
    try {
        . $Gate
        if ($Signed["a-file"] -ne ("0" * 64)) { return "the list was not read" }
        return ""
    } catch { return "$_" }
}
function Check-Refused([string]$Name, [string]$Folder, [string]$Reason) {
    $Answer = Get-Answer $Folder
    if (-not $Answer.Contains($Reason)) { throw "FAIL $Name`n   expected: $Reason`n   actual:   $Answer" }
    Write-Host "ok   $Name"
}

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
    # Linux has no such lock.
    if ($env:SystemRoot) { Check "nobody can write the file that was checked" $Written $false }

    # An ssh-keygen of Windows may never return for a signed file over 8192 bytes (#5370): it gets the
    # signed digest of the list.
    $NotSigned = "failed its signature check: SHA256SUMS is not signed by Ragon's release key"
    $Long = New-Release "long" 400
    Check "the long list has $((Get-Item -LiteralPath (Join-Path $Long "SHA256SUMS")).Length) bytes" ((Get-Item -LiteralPath (Join-Path $Long "SHA256SUMS")).Length -gt 8192) $true
    Check "the long list passes" (Get-Answer $Long) ""
    [IO.File]::AppendAllText((Join-Path $Long "SHA256SUMS"), "x")
    Check-Refused "the long list, changed at its end, is refused" $Long "$NotSigned (SHA256SUMS does not match its signed digest)"

    $Short = New-Release "short" 100
    Check "a short list with a digest passes" (Get-Answer $Short) ""
    $Digest = Join-Path $Short "SHA256SUMS.digest"
    Set-Digest $Short $Changed
    Check-Refused "the signed digest of another list is refused" $Short "$NotSigned (SHA256SUMS does not match its signed digest)"
    Set-Digest $Short (Join-Path $Short "SHA256SUMS")
    [IO.File]::AppendAllText($Digest, "x")
    Check-Refused "a digest changed after it was signed is refused" $Short $NotSigned
    Set-Digest $Short (Join-Path $Short "SHA256SUMS") -Namespace "ragon-release"
    Check-Refused "a digest signed as a list is refused" $Short $NotSigned
    $Other = Join-Path $Temp "other-key"
    New-Key $Other
    Set-Digest $Short (Join-Path $Short "SHA256SUMS") -By $Other
    Check-Refused "a digest signed with another key is refused" $Short $NotSigned
    Remove-Item -LiteralPath "$Digest.sig"
    Check-Refused "a digest without its signature is refused" $Short "has only one of SHA256SUMS.digest and SHA256SUMS.digest.sig"
    Set-Digest $Short (Join-Path $Short "SHA256SUMS")
    Remove-Item -LiteralPath $Digest
    Check-Refused "a signature without its digest is refused" $Short "has only one of SHA256SUMS.digest and SHA256SUMS.digest.sig"

    # A new release key, endorsed by the trusted one, signs the digest.
    $Rotated = New-Release "rotated" 400
    $NewKey = Join-Path $Rotated "release-key-transition.pub"
    Copy-Item -LiteralPath "$Other.pub" -Destination $NewKey
    Add-Signature $Key "ragon-release-key" $NewKey
    Set-Digest $Rotated (Join-Path $Rotated "SHA256SUMS") -By $Other
    Check "a digest signed with an endorsed new key passes" (Get-Answer $Rotated) ""

    # A release from before the digest.
    $Older = New-Release "older" 100 -Older
    Check "an older release passes" (Get-Answer $Older) ""
    [IO.File]::AppendAllText((Join-Path $Older "SHA256SUMS"), "x")
    Check-Refused "an older release, changed after it was signed, is refused" $Older $NotSigned
    $LongOlder = New-Release "long-older" 400 -Older
    Check-Refused "an older release with a long list is refused, not waited for" $LongOlder "$NotSigned (SHA256SUMS has 29200 bytes; the ssh-keygen of Windows checks at most 8192)"

    $Watch = [Diagnostics.Stopwatch]::StartNew()
    $Keygen = $Hanging
    Check-Refused "an ssh-keygen that never answers is ended" (New-Item -ItemType Directory -Path (Join-Path $Temp "hang") | ForEach-Object {
        Get-ChildItem -LiteralPath $Rotated -File | Where-Object { $_.Name -notlike "release-key*" } | Copy-Item -Destination $_.FullName; $_.FullName
    }) "$NotSigned (ssh-keygen gave no answer in 30 seconds)"
    Check "within a minute" ($Watch.Elapsed.TotalSeconds -lt 60) $true
} finally {
    foreach ($Stream in $Held) { $Stream.Dispose() }
    Remove-Item -LiteralPath $Temp -Recurse -Force
}
Write-Host "Signature checks passed."
