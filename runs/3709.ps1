# est_minutes=140
# Run elevated in a checkpointed disposable Windows 11 guest with no installed node.
# Under win-vm run-row.sh, ROW_PHASE=1 runs pre-restart checks and exits 3010; ROW_PHASE=2 verifies post-restart cleanup.
param(
    [string]$Kit = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$result = 'FAIL'
$head = 'unknown'
$restartRequested = $false

function Resolve-CheckoutHead([string]$RepoRoot, [string]$KitPath) {
    if (Test-Path -LiteralPath (Join-Path $RepoRoot '.git')) {
        $rev = git -C $RepoRoot rev-parse --verify HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $rev) { return $rev.Trim() }
    }
    if ($env:RAGON_NATIVE_ARCHIVE_HEAD -match '^[0-9a-f]{40}$') {
        return $env:RAGON_NATIVE_ARCHIVE_HEAD
    }
    foreach ($dir in @($KitPath, (Get-Location).Path)) {
        if ($dir) {
            $stamp = Join-Path $dir 'cand\COMMIT'
            if (Test-Path -LiteralPath $stamp) {
                $val = (Get-Content -LiteralPath $stamp -Raw).Trim()
                if ($val -match '^[0-9a-f]{40}$') { return $val }
            }
        }
    }
    return 'unknown'
}

function Invoke-SlotStep([string]$Shell, [string]$KitDir, [string[]]$SlotArgs, [string]$ExpectedPattern) {
    $lines = & $Shell -NoProfile -ExecutionPolicy Bypass -File (Join-Path $KitDir 'slot3709.ps1') @SlotArgs 2>&1
    $code = $LASTEXITCODE
    foreach ($line in $lines) { Write-Output $line }
    $matched = $false
    foreach ($line in $lines) {
        if ([string]$line -match $ExpectedPattern) { $matched = $true }
    }
    if ($code -ne 0 -or -not $matched) {
        throw "Qualification phase failed (exit=$code): $($SlotArgs -join ' ')"
    }
}

try {
    $kitDir = ''
    if ($Kit) {
        $kitDir = (Resolve-Path -LiteralPath $Kit -ErrorAction Stop).Path
    } elseif (Test-Path -LiteralPath (Join-Path (Get-Location).Path 'slot3709.ps1')) {
        $kitDir = (Get-Location).Path
    }
    $head = Resolve-CheckoutHead -RepoRoot $root -KitPath $kitDir
    if ($head -eq 'unknown') { throw 'Cannot identify the checkout or kit commit.' }
    if ($env:OS -ne 'Windows_NT') { throw 'An elevated disposable Windows guest is required.' }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Administrator privileges are required.'
    }

    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    if (-not (Test-Path -LiteralPath $shell)) { $shell = 'powershell.exe' }

    if ($kitDir) {
        foreach ($required in @('SUMS', 'slot3709.ps1', 'judge.ps1')) {
            if (-not (Test-Path -LiteralPath (Join-Path $kitDir $required))) {
                throw "Missing kit file: $required"
            }
        }
        $phase = if ($env:ROW_PHASE) { [int]$env:ROW_PHASE } else { 0 }
        if ($phase -le 1) {
            Invoke-SlotStep $shell $kitDir @('-Side', 'base', '-In', $kitDir) '^RESULT base all: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'drills') '^RESULT cand drills: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'install') '^RESULT cand install: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'update') '^RESULT cand update: as expected, 0 left,'
            if ($env:ROW_OUT -and (Test-Path -LiteralPath $env:ROW_OUT)) {
                Copy-Item -Path (Join-Path $kitDir 'after-restart.txt') -Destination $env:ROW_OUT -Force -ErrorAction SilentlyContinue
            }
            if ($phase -eq 1) {
                $restartRequested = $true
            } else {
                throw 'Restart required before post-restart verification (run under ROW_PHASE=1/2).'
            }
        } elseif ($phase -eq 2) {
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'after-restart') '^RESULT cand after-restart: as expected, 0 left, 0 after a restart, exit 0$'
            $result = 'PASS'
        } else {
            throw "Unexpected ROW_PHASE: $phase"
        }
    } else {
        $manifest = Join-Path $root 'ragon-rs\supervisor\Cargo.toml'
        if (-not (Test-Path -LiteralPath $manifest)) {
            throw 'Neither a packed qualification kit nor the supervisor checkout is present.'
        }
        $lines = & cargo test --release --manifest-path $manifest --test folder_drills -- --include-ignored --test-threads=1 2>&1
        $code = $LASTEXITCODE
        $passed = $false
        foreach ($line in $lines) {
            Write-Output $line
            if ([string]$line -match '^test result: ok\. 8 passed; 0 failed; 0 ignored') { $passed = $true }
        }
        if ($code -ne 0 -or -not $passed) {
            throw "Elevated supervisor folder drills failed (exit=$code)."
        }
        $result = 'PASS'
    }
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
}

if ($restartRequested) {
    Write-Output "RUN-PHASE issue=3709 phase=1 status=restart-requested head=$head"
    exit 3010
}

Write-Output "RUN-RESULT issue=3709 result=$result platform=windows head=$head needs=clean-install"
if ($result -eq 'FAIL') { exit 1 }
exit 0
