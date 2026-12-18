# Run one quarter of the staged Go unit binaries, in their package directories.
# Use the patched Forgejo checkout, a private test account and a fresh results directory.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Source,
    [Parameter(Mandatory)][string]$Stage,
    [Parameter(Mandatory)][string]$Results,
    [Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ManifestSha256,
    [Parameter(Mandatory)][ValidateRange(1,4)][int]$Shard
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Source = (Resolve-Path -LiteralPath $Source).Path
$Stage = (Resolve-Path -LiteralPath $Stage).Path
$manifest = Join-Path $Stage 'units.tsv'
if ($env:OS -ne 'Windows_NT') { throw 'Native Windows execution required' }
& git -C $Source merge-base --is-ancestor 753f7edc775a97e66cd13d410404d5edc99b6b04 HEAD
if ($LASTEXITCODE) { throw 'Expected the patched Forgejo 15.0.11 checkout' }
if ((Get-FileHash -LiteralPath $manifest -Algorithm SHA256).Hash -ne $ManifestSha256) {
    throw 'Staged manifest does not match the reviewed binaries'
}
$units = @(Import-Csv -LiteralPath $manifest -Delimiter "`t")
if ($units.Count -ne 220) { throw 'Expected 220 unit packages' }
$dir = New-Item -ItemType Directory -Path (Join-Path $Results "units-$Shard")
$summary = Join-Path $dir.FullName 'results.tsv'
"package`texit" | Set-Content -LiteralPath $summary -Encoding utf8
$env:TZ = 'UTC'
# Forgejo otherwise tries to infer the source root from its compilation path.
$env:GITEA_ROOT = $Source
$failed = 0
for ($i = $Shard - 1; $i -lt $units.Count; $i += 4) {
    $unit = $units[$i]
    $exe = Join-Path $Stage $unit.binary
    if ((Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash -ne $unit.sha256) {
        throw "Binary checksum mismatch for $($unit.package)"
    }
    $relative = $unit.package -replace '^forgejo\.org/?', ''
    $cwd = if ($relative) { Join-Path $Source $relative } else { $Source }
    $log = Join-Path $dir.FullName $i
    $process = Start-Process -FilePath $exe -ArgumentList '-test.v','-test.timeout=10m' -WorkingDirectory $cwd -PassThru -NoNewWindow -RedirectStandardOutput "$log.out" -RedirectStandardError "$log.err"
    $null = $process.Handle
    if (-not $process.WaitForExit(660000)) {
        & taskkill.exe /PID $process.Id /T /F | Out-Null
        $code = 'timeout'
    } else {
        $process.WaitForExit()
        $code = $process.ExitCode
    }
    "$($unit.package)`t$code" | Add-Content -LiteralPath $summary -Encoding utf8
    if ($code -ne 0) { $failed++ }
}
if ($failed) { throw "$failed package(s) failed; see $summary and per-package logs" }
Write-Output "PASS native Windows unit shard $Shard (55 packages)"
