# est_minutes=4 needs=none platform=windows scope=platform-specific
# Issue #5076: a client holds one sign-in, for one primary.
# Runs the kit's ragon against stand-in primaries on loopback, each case in a throwaway home of its own.
# covers: as 5076.sh, but for the two cases that need a terminal.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '5076' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $ragon = @('bin/ragon.exe', 'ragon.exe', 'App/resources/ragon.exe', 'desktop/App/resources/ragon.exe',
        'resources/ragon.exe') | ForEach-Object { Join-Path $kit $_ } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$ragon) { throw 'No ragon.exe in RUN_KIT' }
    $python = Get-Command python.exe -ErrorAction SilentlyContinue |
        Where-Object Source -NotLike '*\WindowsApps\*' | Select-Object -First 1
    if (!$python) { throw 'This proof needs python.exe on PATH' }
    $env:PYTHONUTF8 = '1'
    $log = Join-Path $evidence 'cases.log'
    & $python.Source (Join-Path $source 'runs/5076.py') $ragon $evidence 2>&1 |
        ForEach-Object { "$_" } | Tee-Object -FilePath $log | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'Not every case passed (see cases.log)' }
}
