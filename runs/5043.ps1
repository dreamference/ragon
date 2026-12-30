# est_minutes=75 needs=clean-install platform=windows scope=platform-specific
# Kit: manifest.json (prior_version, version, optional release_repo), bin/ragon.exe and signed prior-assets/.
# RUN_PRIOR_ASSETS, RUN_PRIOR_VERSION and RUN_CANDIDATE_VERSION override these defaults. RAGON_RELEASE_REPO can select
# the authorized release channel that serves the candidate to the real installed updater.
. (Join-Path $env:RUN_REPO 'runs/windows-replay.ps1')

Invoke-Replay 5043 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=clean-install' {
    Assert-WindowsGuest
    $kit = Get-WindowsKit
    $candidate = Require-RunFile (Join-Path $kit 'bin/ragon.exe') 'candidate launcher is missing'
    $manifest = Get-Content -LiteralPath (Join-Path $kit 'manifest.json') -Raw | ConvertFrom-Json -AsHashtable
    if (!$env:RUN_PRIOR_ASSETS) { $env:RUN_PRIOR_ASSETS = Join-Path $kit 'prior-assets' }
    if (!$env:RUN_PRIOR_VERSION) { $env:RUN_PRIOR_VERSION = $manifest['prior_version'] }
    if (!$env:RUN_CANDIDATE_VERSION) { $env:RUN_CANDIDATE_VERSION = $manifest['version'] }
    if (!$env:RAGON_RELEASE_REPO) { $env:RAGON_RELEASE_REPO = $manifest['release_repo'] }
    if (!$env:RUN_PRIOR_ASSETS -or !$env:RUN_PRIOR_VERSION -or !$env:RUN_CANDIDATE_VERSION) {
        Block-Run 'signed prior release and both release versions are required'
    }
    $null = Require-RunFile (Join-Path $env:RUN_PRIOR_ASSETS 'SHA256SUMS.sig') 'prior release signature is missing'
    $install = Require-RunFile (Join-Path $source 'install.ps1') 'Windows installer is missing'
    if ($env:RUN_PRIOR_VERSION -ceq $env:RUN_CANDIDATE_VERSION) { throw 'An earlier release is required' }
    if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($fixture)).DriveFormat -ne 'NTFS') {
        Block-Run 'fixture must be on NTFS'
    }

    $env:USERPROFILE = Join-Path $fixture 'home'
    $env:HOME = $env:USERPROFILE
    $env:LOCALAPPDATA = Join-Path $env:HOME 'AppData/Local'
    $env:APPDATA = Join-Path $env:HOME 'AppData/Roaming'
    $env:CODEX_HOME = Join-Path $env:HOME '.ragon'
    $env:RAGON_DESK_FOLDER = Join-Path $env:HOME 'Documents/Ragon'
    $env:DREAMFERENCE_CONFIG_PATH = Join-Path $env:HOME 'dreamference.toml'
    $env:RAGON_INSTALL_DIR = Join-Path $env:LOCALAPPDATA 'Programs/Ragon/bin'
    foreach ($directory in @($env:CODEX_HOME, $env:RAGON_DESK_FOLDER, $env:APPDATA, $env:LOCALAPPDATA)) {
        [void][IO.Directory]::CreateDirectory($directory)
    }
    "[features]`ndesk_work = true" | Set-Content -LiteralPath (Join-Path $env:CODEX_HOME 'config.toml')
    $shell = (Get-Process -Id $PID).Path
    Invoke-ReplayCommand 'install-prior.log' $shell @('-NoProfile','-NonInteractive','-File',$install,
        '-Source',$env:RUN_PRIOR_ASSETS,'-Version',$env:RUN_PRIOR_VERSION,'-NoPath','-NoApp','-NoSandbox')
    $exe = Join-Path $env:RAGON_INSTALL_DIR 'ragon.exe'
    Invoke-ReplayCommand 'prior-version.log' $exe @('--version')
    $before = (Get-Content -LiteralPath (Join-Path $evidence 'prior-version.log') -Raw).Trim()
    Assert-ReplayVersion $env:RUN_PRIOR_VERSION $before
    $expectedHash = (Get-FileHash -LiteralPath $candidate).Hash
    if ((Get-FileHash -LiteralPath $exe).Hash -eq $expectedHash) { throw 'Prior launcher already equals the candidate' }

    Invoke-ReplayCommand 'update.log' $exe @('update')
    Invoke-ReplayCommand 'candidate-version.log' $exe @('--version')
    $after = (Get-Content -LiteralPath (Join-Path $evidence 'candidate-version.log') -Raw).Trim()
    Assert-ReplayVersion $env:RUN_CANDIDATE_VERSION $after
    if ((Get-FileHash -LiteralPath $exe).Hash -cne $expectedHash) {
        throw 'Installed update does not match the requested candidate'
    }

    Push-Location $env:RAGON_DESK_FOLDER
    try {
        $document = Join-Path $env:RAGON_DESK_FOLDER 'report.docx'
        $original = [byte[]]@(0, 5, 37, 128, 255)
        $notes = [byte[]]@(255, 0, 23, 10)
        [IO.File]::WriteAllBytes($document, $original)
        Set-Content -LiteralPath $document -Stream notes -AsByteStream -Value $notes
        $event = @{
            session_id = 'desk-upgrade-proof'; cwd = $env:RAGON_DESK_FOLDER
            hook_event_name = 'PreToolUse'; tool_name = 'Bash'; tool_input = @{ command = 'rm report.docx' }
        } | ConvertTo-Json -Compress
        $event | & $exe desk snapshot > (Join-Path $evidence 'snapshot-hook.log') 2> (Join-Path $evidence 'snapshot-hook.stderr')
        if ($LASTEXITCODE -ne 0) { throw 'Snapshot hook failed (see snapshot-hook logs)' }
        $hookOutput = Get-Item -LiteralPath (Join-Path $evidence 'snapshot-hook.log')
        if ($hookOutput.Length) { throw 'Snapshot hook reported a notice (see snapshot-hook.log)' }
        Remove-Item -LiteralPath $document
        if (Test-Path -LiteralPath $document) { throw 'Fixture did not delete the document' }
        Invoke-ReplayCommand 'desk-undo.log' $exe @('desk','undo')
        Assert-ReplayBytes $original ([IO.File]::ReadAllBytes($document)) 'Document'
        Assert-ReplayBytes $notes (Get-Content -LiteralPath $document -Stream notes -AsByteStream -Raw) 'NTFS named stream'
        Write-Output 'Installed snapshot and Undo restored both byte streams'
    } finally { Pop-Location }
}
