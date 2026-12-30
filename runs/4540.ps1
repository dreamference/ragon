# needs=two-nodes,model platform=windows est_minutes=120 tools=python3.11,git,bash
$Python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
$Repo = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
$env:RUN_WRAPPER_RECEIPT = '1'
& $Python (Join-Path $Repo 'runs/4540.py') 'windows'
$rc = $LASTEXITCODE
if ($rc -eq 75) { exit 75 }
$result = if ($rc -eq 0) { 'PASS' } else { 'FAIL' }
$plat = if ($env:RUN_PLATFORM -in @('linux', 'spark', 'mac', 'windows')) { $env:RUN_PLATFORM } else { 'unknown' }
$head = if ($env:RUN_HEAD -match '^[0-9a-f]{40}$') { $env:RUN_HEAD } else { 'unknown' }
Write-Output "RUN-RESULT issue=4540 result=$result platform=$plat head=$head needs=two-nodes,model"
exit ([int]($result -ne 'PASS'))
