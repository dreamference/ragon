# est_minutes=15 needs=gpu platform=windows scope=platform-specific
# covers: #689. Packs the engine staged in the pin's input_dir with the release's packager, then runs
# the release's own zip check on it: the packaged ragon-serve.exe loads the pin's check_model_dir and
# must answer one question. Needs that folder, that model and the graphics chip, so it runs under an
# account that can read both. It does not read RUN_KIT. A missing input fails. It does not show the
# release workflow's job or the runner's service account.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '689' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=gpu' {
    $pin = Get-Content -Raw -LiteralPath (Join-Path $source '.github/release-engine-windows.json') | ConvertFrom-Json
    $in = $pin.input_dir
    $names = @($pin.files.PSObject.Properties.Name)
    $staged = @(Get-ChildItem -LiteralPath $in -File)
    if ($staged.Count -ne $names.Count) { throw "$in holds $($staged.Count) files, the pin names $($names.Count)" }
    foreach ($name in $names) {
        $hash = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $in $name)).Hash
        if ($hash -ne $pin.files.$name) { throw "$name in $in does not match the pin" }
    }
    $out = Join-Path $fixture 'zip'
    & (Join-Path $source 'scripts/package_windows_engine.ps1') -BuildDir $in -Version $pin.version `
        -Commit $pin.engine_commit -OutDir $out -RuntimeDirs @() -VerifyArgs '--help' -VerifyExit 2 |
        Set-Content -Encoding utf8 -Path (Join-Path $evidence 'package.log')
    $zip = Join-Path $out "ragon-engine-$($pin.version)-windows-gfx1151.zip"
    Write-Host "zip sha256 $((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant())"
    $env:PYTHONUTF8 = '1'
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python' }
    Invoke-Logged 'zip-check.log' $python @(
        (Join-Path $source 'scripts/ci/windows_engine_zip_check.py'), $zip, $pin.check_model_dir)
    Get-Content -LiteralPath (Join-Path $evidence 'zip-check.log') -Tail 1 | Out-Host
}
