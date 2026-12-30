# needs=two-nodes,model platform=windows est_minutes=120 kit=none tools=python3.11,git,bash
$Python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
& $Python (Join-Path $PSScriptRoot '4540.py') windows
exit $LASTEXITCODE
