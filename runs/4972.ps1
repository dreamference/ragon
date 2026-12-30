# est_minutes=55 needs=none platform=windows kit=none scope=platform-specific
# Run in a provisioned hosted Windows x64 Python test checkout. The single pytest process
# sees the actual hosted profile, including folders created by the browser or test guards.
. (Join-Path $env:RUN_REPO 'runs/windows-replay.ps1')

Invoke-Replay 4972 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    if (!$IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
        Block-Run 'a hosted native Windows x64 Python runner is required'
    }
    if ($env:RUNNER_ENVIRONMENT -cne 'github-hosted' -and $env:RUN_HOSTED_WINDOWS -cne '1') {
        Block-Run 'a hosted Windows Python runner must be reserved'
    }
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python.exe' }
    if (!(Get-Command $python -CommandType Application -ErrorAction SilentlyContinue)) {
        Block-Run 'a Windows Python test environment is required'
    }
    & $python -c 'import pytest' 2>$null
    if ($LASTEXITCODE -ne 0) { Block-Run 'pytest is missing from the Windows test environment' }
    $env:PYTHONDONTWRITEBYTECODE = '1'
    Remove-Item Env:PYTEST_ADDOPTS -ErrorAction SilentlyContinue
    Push-Location $source
    try {
        $xml = Join-Path $evidence 'windows-pytest.xml'
        Invoke-ReplayCommand 'windows-pytest.log' $python @('-m','pytest','-p','no:cacheprovider',
            '--basetemp',(Join-Path $fixture 'pytest'),'--junitxml',$xml)
        [xml]$report = Get-Content -LiteralPath $xml -Raw
        $docs = @($report.SelectNodes("//testcase[starts-with(@name,'test_documented_script_line_runs_and_knows_its_flags')]"))
        if (!$docs.Count -or @($docs | Where-Object { $_.SelectSingleNode('skipped|failure|error') }).Count) {
            throw 'The documented-script Windows cases did not all run successfully'
        }
    } finally { Pop-Location }
}
