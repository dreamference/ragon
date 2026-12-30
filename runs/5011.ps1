# needs=model,gpu platform=windows est_minutes=30 kit=none tools=python3.11,git
$Python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
& $Python (Join-Path $PSScriptRoot '5011.py')
exit $LASTEXITCODE
