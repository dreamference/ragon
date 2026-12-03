<#
.SYNOPSIS
    Runs fit.ps1 under Windows PowerShell 5.1 against each fixture case and compares the answer.

.DESCRIPTION
    Used by .github/workflows/windows.yml. For every directory under tests/fixtures/fit-win it
    runs fit.ps1 -Json and the text form with RAGON_FIT_FIXTURES set to that directory (the real
    probe never runs), compares the JSON with expected.json, and checks that none of the planted
    identifiers (host name, user name, serial, MAC, IP) and no fixture path appears in either
    output. Exit code 1 on any difference.
#>
param(
    [string]$Fit = (Join-Path $PSScriptRoot "fit.ps1"),
    [string]$Fixtures = (Join-Path $PSScriptRoot "..\..\tests\fixtures\fit-win")
)
$ErrorActionPreference = "Stop"

function ConvertTo-Canonical {
    # A stable text form of a parsed JSON value: keys sorted, numbers in invariant culture.
    param($Value)
    if ($null -eq $Value) { return "null" }
    if ($Value -is [System.Management.Automation.PSCustomObject]) {
        $parts = foreach ($p in ($Value.PSObject.Properties | Sort-Object Name)) { '"' + $p.Name + '":' + (ConvertTo-Canonical $p.Value) }
        return "{" + (@($parts) -join ",") + "}"
    }
    if ($Value -is [string]) { return '"' + $Value + '"' }
    if ($Value -is [bool]) { return $Value.ToString().ToLower() }
    return ([double]$Value).ToString("R", [Globalization.CultureInfo]::InvariantCulture)
}

function Invoke-Fit {
    param([string]$Case, [switch]$AsJson)
    $env:RAGON_FIT_FIXTURES = $Case
    $argList = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $Fit)
    if ($AsJson) { $argList += "-Json" }
    $out = & powershell.exe @argList 2>&1
    if ($LASTEXITCODE -ne 0) { throw "fit.ps1 exited with $LASTEXITCODE on $Case`n$($out -join "`n")" }
    return ($out -join "`n")
}

$failed = 0
foreach ($dir in Get-ChildItem -LiteralPath $Fixtures -Directory) {
    $case = $dir.FullName
    $problems = @()
    $json = Invoke-Fit $case -AsJson
    $text = Invoke-Fit $case
    $got = $json | ConvertFrom-Json
    $want = Get-Content -LiteralPath (Join-Path $case "expected.json") -Raw | ConvertFrom-Json
    if ((ConvertTo-Canonical $got) -ne (ConvertTo-Canonical $want)) {
        $problems += "JSON differs`n  got:  $(ConvertTo-Canonical $got)`n  want: $(ConvertTo-Canonical $want)"
    }
    $tierLabel = @{ full = "full node"; entry = "entry node"; client = "client only" }[[string]$want.tier]
    if ($text -notmatch [regex]::Escape("Tier: $tierLabel")) { $problems += "text lacks 'Tier: $tierLabel'" }
    $planted = @()
    foreach ($f in @("computer", "user", "bios", "nic")) {
        $o = Get-Content -LiteralPath (Join-Path $case "$f.json") -Raw | ConvertFrom-Json
        foreach ($p in $o.PSObject.Properties) { $planted += [string]$p.Value }
    }
    $planted += $case
    foreach ($s in $planted) {
        if ($json.Contains($s) -or $text.Contains($s)) { $problems += "output contains the planted value '$s'" }
    }
    if ($problems.Count -gt 0) {
        $failed++
        Write-Host "FAIL $($dir.Name)"
        $problems | ForEach-Object { Write-Host "  $_" }
    } else {
        Write-Host "ok   $($dir.Name): $($want.tier)"
    }
}
Remove-Item Env:\RAGON_FIT_FIXTURES -ErrorAction SilentlyContinue
if ($failed -gt 0) { exit 1 }
