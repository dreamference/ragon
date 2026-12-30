# needs=two-nodes,screen platform=windows est_minutes=15 kit=none tools=python3.11,node,git
$Python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
& $Python (Join-Path $PSScriptRoot '5012.py') windows
exit $LASTEXITCODE
