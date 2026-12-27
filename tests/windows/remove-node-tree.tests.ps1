# The installer's Remove-NodeTree on real NTFS access lists (#4697): a paired node's key is private
# to the service's account, so an administrator may delete it through its folder but may not change
# its attributes. The function is taken from install.ps1 as it stands.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tests\windows\remove-node-tree.tests.ps1
#
# It works in a new folder under TEMP and needs no elevation. Plain PowerShell 5.1, no Pester.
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
    $_ -is [Management.Automation.Language.FunctionDefinitionAst] -and $_.Name -eq "Remove-NodeTree"
} | ForEach-Object { $_.Extent.Text })
Check "install.ps1 has the function under test" $Pieces.Count 1
Invoke-Expression ($Pieces -join "`n")

$Temp = Join-Path ([IO.Path]::GetTempPath()) ("ragon tree " + [Guid]::NewGuid().ToString("N"))
$Node = Join-Path $Temp "node"
$Outside = Join-Path $Temp "outside"
$Private = Join-Path $Node "cluster-tls\node.key"
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Private), $Outside | Out-Null
try {
    Set-Content -LiteralPath $Private -Value "key"
    Set-Content -LiteralPath (Join-Path $Node "read-only") -Value "old"
    (Get-Item -LiteralPath (Join-Path $Node "read-only")).IsReadOnly = $true
    Set-Content -LiteralPath (Join-Path $Outside "kept") -Value "kept"
    & "$env:SystemRoot\System32\cmd.exe" /c mklink /J (Join-Path $Node "link") $Outside | Out-Null
    # As ragon-rs/supervisor/src/private_file.rs leaves it: one account named, nothing inherited.
    # A service SID that nobody running this test is.
    & "$env:SystemRoot\System32\icacls.exe" $Private /inheritance:r /grant:r "*S-1-5-80-1-2-3-4-5:F" | Out-Null
    Check "the private file is closed" $LASTEXITCODE 0
    $Refused = $false
    try { [IO.File]::SetAttributes($Private, [IO.FileAttributes]::Normal) } catch [UnauthorizedAccessException] { $Refused = $true }
    catch [Management.Automation.MethodInvocationException] { $Refused = $_.Exception.InnerException -is [UnauthorizedAccessException] }
    Check "its attributes may not be changed here (else this test proves nothing)" $Refused $true

    Remove-NodeTree $Node

    Check "the tree with the private and the read-only file is gone" (Test-Path -LiteralPath $Node) $false
    Check "what a junction in it points to stays" (Test-Path -LiteralPath (Join-Path $Outside "kept")) $true
} finally {
    if (Test-Path -LiteralPath $Private) { & "$env:SystemRoot\System32\icacls.exe" $Private /reset | Out-Null }
    if (Test-Path -LiteralPath (Join-Path $Node "link")) { [IO.Directory]::Delete((Join-Path $Node "link")) }
    Remove-Item -Recurse -Force -LiteralPath $Temp -ErrorAction SilentlyContinue
}
