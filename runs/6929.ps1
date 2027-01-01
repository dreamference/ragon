# est_minutes=15 needs=model platform=windows scope=platform-specific kit=none tools=python3.11,tar.exe
# covers: a Windows node on an AMD card, whose recipe has no image input: each refused picture counts as not proven, and
# no row of the table disagrees. It is the run of runs/920.ps1 with a receipt for this issue.
& (Join-Path $env:RUN_REPO 'runs/920.ps1') -WindowsAmdProof
exit $LASTEXITCODE
