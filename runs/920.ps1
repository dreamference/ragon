# est_minutes=15 needs=model platform=windows scope=platform-specific kit=none tools=python3.11,tar.exe
# covers: CA13 on Windows with an AMD or RTX card: every Claude field against the gate of this commit with the box's own
# model, the switch off and on, as runs/920.sh does elsewhere.
param([switch]$WindowsAmdProof)
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
# The engine behind the box's own gate, or alone at the public port. It is asked and never changed.
$engine = $null
$ports = if ($env:RAGON_RUN_ENGINE_PORT) { $env:RAGON_RUN_ENGINE_PORT -split ' ' } else { '18000', '8000' }
$ask = '{"messages": [{"role": "user", "content": "one two"}]}'
foreach ($port in $ports) {
    try {
        $listed = Invoke-RestMethod -TimeoutSec 10 "http://127.0.0.1:$port/v1/models"
        if (@($listed.data)[0].owned_by -cne 'ragon-engine') { continue }
        [void](Invoke-RestMethod -TimeoutSec 10 -Method Post -ContentType 'application/json' -Body $ask "http://127.0.0.1:$port/tokenize")
        $engine = $port
        break
    } catch { continue }
}
if (!$engine) {
    Write-Output 'No verdict: no ragon-serve with /tokenize (#914) answers on this box'
    exit 75
}
# The platform by its name in the public table: the card whose library this engine has loaded.
$loaded = @()
try {
    $owner = @(Get-NetTCPConnection -State Listen -LocalPort $engine | ForEach-Object { $_.OwningProcess })[0]
    $loaded = @((Get-Process -Id $owner).Modules | ForEach-Object { $_.ModuleName })
} catch { Write-Output "The engine's process cannot be read: $_" }
$proven = @(
    if ($loaded -match '^amdhip64') { 'windows-amd' }
    if ($loaded -match '^nvcuda') { 'windows-rtx' }
)
if ($proven.Count -ne 1) {
    Write-Output "BLOCKED: cannot tell which card the engine at port $engine runs on"
    exit 75
}
Write-Output "Platform: $proven"
if ($WindowsAmdProof -and $proven[0] -cne 'windows-amd') {
    Write-Output 'BLOCKED: this proof needs an engine on an AMD card'
    exit 75
}
$issue = if ($WindowsAmdProof) { '6929' } else { '920' }
Invoke-IssueRun $issue 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=model' {
    $checkout = Copy-RunSource @('dreamference', 'tests/fixtures', 'tests/claude_api', 'scripts', 'runs/920.py', 'pyproject.toml')
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    Invoke-Logged 'venv.log' $python @('-m', 'venv', (Join-Path $fixture 'venv'))
    $python = Join-Path $fixture 'venv/Scripts/python.exe'
    Invoke-Logged 'python.log' $python @('-m', 'pip', 'install', '--no-input', '--no-cache-dir', 'pytest', 'requests',
        'pyyaml', 'toml', 'rich', 'argon2-cffi', 'cryptography', 'numpy')
    # No file of the user's node is read: the run has a home of its own.
    $homes = New-Item -ItemType Directory -Path (Join-Path $fixture 'home')
    foreach ($name in 'HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA') { Set-Item "Env:$name" $homes.FullName }
    $env:PYTHONPATH = $checkout
    $env:PYTHONUTF8 = '1'
    $env:PYTHONDONTWRITEBYTECODE = '1'
    Push-Location $checkout
    try {
        Invoke-Logged 'run.log' $python @('runs/920.py', 'run', (Join-Path $fixture 'state'), $engine, $evidence, $proven[0])
    } finally {
        Pop-Location
    }
    Get-Content -LiteralPath (Join-Path $evidence 'run.log') -Tail 20 | Out-Host
}
