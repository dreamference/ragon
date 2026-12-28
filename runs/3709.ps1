# est_minutes=140
# Run elevated in a checkpointed disposable Windows 11 guest with no installed node.
# With the packed kit it takes two parts: ROW_PHASE=1 runs what comes before the restart and exits 3010, ROW_PHASE=2
# verifies the clean-up after it. ROW_OUT is a folder that stays between them. The kit is -Kit, RUN_KIT, the current
# folder, or the folder `qualification` in it or beside this script. The commit that the kit has to be of comes from
# outside the kit: RUN_HEAD, RAGON_NATIVE_ARCHIVE_HEAD, this checkout, or issue.json beside this script.
#   run-row.sh --script runs/3709.ps1 --with qualification --with issue.json --with python.zip --timeout 10800
# issue.json is {"issue":"3709","head":"<the commit>"}. python.zip is for a guest that has no Python.
param(
    [string]$Kit = ''
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$result = 'FAIL'
$head = 'unknown'
$restartRequested = $false
$kitDir = ''

# The commit under test, by everyone who names it. What the kit says of itself is not among them.
function Resolve-ExpectedHead([string]$RepoRoot, [string]$ScriptDir) {
    $told = @()
    if ($env:RUN_HEAD) { $told += $env:RUN_HEAD }
    if ($env:RAGON_NATIVE_ARCHIVE_HEAD) { $told += $env:RAGON_NATIVE_ARCHIVE_HEAD }
    if (Test-Path -LiteralPath (Join-Path $RepoRoot '.git')) {
        $rev = git -C $RepoRoot rev-parse --verify HEAD 2>$null
        if ($LASTEXITCODE -eq 0 -and $rev) { $told += $rev }
    }
    $staged = Join-Path $ScriptDir 'issue.json'
    if (Test-Path -LiteralPath $staged) {
        $row = Get-Content -LiteralPath $staged -Raw | ConvertFrom-Json
        if ([string]$row.issue -ne '3709') { throw "issue.json is of issue $($row.issue)." }
        $told += [string]$row.head
    }
    $heads = @($told | ForEach-Object { $_.Trim().ToLowerInvariant() } | Select-Object -Unique)
    if ($heads.Count -eq 0) { throw 'No expected head: set RUN_HEAD or put issue.json beside this script.' }
    if ($heads.Count -ne 1) { throw "The expected heads do not agree: $($heads -join ', ')" }
    if ($heads[0] -notmatch '^[0-9a-f]{40}$') { throw "The expected head is no full commit: $($heads[0])" }
    return $heads[0]
}

function Find-Kit([string]$Named, [string]$ScriptDir) {
    if ($Named) { return (Resolve-Path -LiteralPath $Named -ErrorAction Stop).Path }
    $here = (Get-Location).Path
    $places = @($here, (Join-Path $here 'qualification'), (Join-Path $ScriptDir 'qualification'))
    if ($env:RUN_KIT) { $places = @($env:RUN_KIT, (Join-Path $env:RUN_KIT 'qualification')) }
    foreach ($dir in $places) {
        if (Test-Path -LiteralPath (Join-Path $dir 'slot3709.ps1')) { return (Resolve-Path -LiteralPath $dir).Path }
    }
    if ($env:RUN_KIT) { throw 'RUN_KIT holds no qualification kit.' }
    return ''
}

# The kit is the build under test, and each file in it is the one that was packed.
function Assert-Kit([string]$KitDir, [string]$ExpectedHead) {
    foreach ($required in @('SUMS', 'slot3709.ps1', 'judge.ps1', 'drills/cand/COMMIT')) {
        if (-not (Test-Path -LiteralPath (Join-Path $KitDir $required))) { throw "Missing kit file: $required" }
    }
    $stamp = (Get-Content -LiteralPath (Join-Path $KitDir 'drills/cand/COMMIT') -Raw).Trim()
    if ($stamp -cne $ExpectedHead) { throw "The kit is of $stamp, not of $ExpectedHead." }
    $listed = @()
    foreach ($line in Get-Content -LiteralPath (Join-Path $KitDir 'SUMS')) {
        if (-not $line) { continue }
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { throw "SUMS has a line that is no sum: $line" }
        $sum, $name = $Matches[1], $Matches[2]
        $file = Join-Path $KitDir $name
        if (-not (Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $sum) {
            throw "$name is not the file that was packed."
        }
        $listed += $name
    }
    foreach ($required in @('slot3709.ps1', 'judge.ps1', 'drills/cand/COMMIT')) {
        if ($listed -cnotcontains $required) { throw "SUMS does not list $required." }
    }
}

# What the first part leaves for the second: this kit, this commit, this computer and the list of what waits for the restart.
function Get-PhaseReceipt([string]$KitDir, [string]$ExpectedHead) {
    $sums = (Get-FileHash -LiteralPath (Join-Path $KitDir 'SUMS') -Algorithm SHA256).Hash
    $list = Join-Path $KitDir 'after-restart.txt'
    $waits = if (Test-Path -LiteralPath $list) { (Get-FileHash -LiteralPath $list -Algorithm SHA256).Hash } else { 'none' }
    return "phase=1 result=PASS head=$ExpectedHead sums=$sums computer=$([Environment]::MachineName) after-restart=$waits"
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
    $head = Resolve-ExpectedHead $root $PSScriptRoot
    $kitDir = Find-Kit $Kit $PSScriptRoot
    $phase = [string]$env:ROW_PHASE
    $receipt = ''
    if ($kitDir) {
        if ($phase -notin @('1', '2')) { throw 'The kit takes a restart: run it with ROW_PHASE 1 or 2.' }
        if (-not $env:ROW_OUT -or -not (Test-Path -LiteralPath $env:ROW_OUT -PathType Container)) {
            throw 'ROW_OUT has to be a folder that stays between the two phases.'
        }
        $receipt = Join-Path $env:ROW_OUT 'phase1-3709.txt'
        if ($phase -eq '1' -and (Test-Path -LiteralPath $receipt)) { Remove-Item -LiteralPath $receipt -Force }
    } elseif ($phase -notin @('', '1')) {
        throw "Unexpected ROW_PHASE ${phase}: a restart belongs to a kit, and there is none."
    }
    if ($kitDir) {
        Assert-Kit $kitDir $head
        if ($phase -eq '2') {
            $left = if (Test-Path -LiteralPath $receipt) { ([string](Get-Content -LiteralPath $receipt -Raw)).Trim() } else { '' }
            if ($left -cne (Get-PhaseReceipt $kitDir $head)) { throw 'Phase 1 of this kit and head has not passed.' }
        }
    }
    if ($env:OS -ne 'Windows_NT') { throw 'An elevated disposable Windows guest is required.' }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Administrator privileges are required.'
    }

    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
    if (-not (Test-Path -LiteralPath $shell)) { $shell = 'powershell.exe' }

    if ($kitDir) {
        $python = Join-Path $env:SystemDrive 'Python'
        $packed = Join-Path $PSScriptRoot 'python.zip'
        if (Test-Path -LiteralPath $packed) {
            if (-not (Test-Path -LiteralPath $python)) { Expand-Archive -LiteralPath $packed -DestinationPath $python }
            $env:Path = "$python;$env:Path"
        }
        foreach ($tool in @('python.exe', 'ssh-keygen.exe')) {
            if (-not (Get-Command $tool -CommandType Application -ErrorAction SilentlyContinue)) { throw "The kit needs $tool." }
        }
        if ($phase -eq '1') {
            Invoke-SlotStep $shell $kitDir @('-Side', 'base', '-In', $kitDir) '^RESULT base all: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'drills') '^RESULT cand drills: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'install') '^RESULT cand install: as expected, 0 left,'
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'update') '^RESULT cand update: as expected, 0 left,'
            Copy-Item -Path (Join-Path $kitDir 'after-restart.txt') -Destination $env:ROW_OUT -Force -ErrorAction SilentlyContinue
            Set-Content -LiteralPath $receipt -Value (Get-PhaseReceipt $kitDir $head)
            $restartRequested = $true
        } else {
            Invoke-SlotStep $shell $kitDir @('-Side', 'cand', '-In', $kitDir, '-Part', 'after-restart') '^RESULT cand after-restart: as expected, 0 left, 0 after a restart, exit 0$'
            $result = 'PASS'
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
} finally {
    # Now, or a time limit in the second part loses what the first one wrote.
    if ($kitDir -and $env:ROW_OUT) {
        Get-ChildItem -LiteralPath $kitDir -Directory -Filter 'out-*' |
            Copy-Item -Destination $env:ROW_OUT -Recurse -Force -ErrorAction SilentlyContinue
    }
}

if ($restartRequested) {
    Write-Output "RUN-PHASE issue=3709 phase=1 status=restart-requested head=$head"
    exit 3010
}

Write-Output "RUN-RESULT issue=3709 result=$result platform=windows head=$head needs=clean-install"
if ($result -eq 'FAIL') { exit 1 }
exit 0
