# est_minutes=25 needs=clean-install platform=windows scope=platform-specific
# RUN_PREVIOUS_KIT, RUN_PREVIOUS_HEAD and RUN_RELEASE_SIGNER identify the prior
# release and the expected Authenticode certificate thumbprint.
# RUN_RELEASE_REPO (optional) names a release channel that offers the candidate.
$python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python.exe' }
if (!(Get-Command -Name $python -CommandType Application -ErrorAction SilentlyContinue)) {
    Write-Output 'BLOCKED issue=5041 needs=Python 3.11 on the Windows guest'
    exit 75
}
& $python -c 'import sys; sys.exit(sys.version_info < (3, 11))'
if ($LASTEXITCODE -ne 0) {
    Write-Output 'BLOCKED issue=5041 needs=Python 3.11 on the Windows guest'
    exit 75
}
$source = if ($env:RUN_REPO) { $env:RUN_REPO } else { Split-Path -Parent $PSScriptRoot }
& $python (Join-Path $source 'runs/5041.py')
$code = $LASTEXITCODE
if ($code -eq 75) { exit 75 }
$result = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
Write-Output "RUN-RESULT issue=5041 result=$result platform=windows head=$env:RUN_HEAD needs=clean-install"
exit [int]($result -ne 'PASS')
