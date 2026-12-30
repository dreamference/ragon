# est_minutes=150 needs=clean-install,gpu platform=windows scope=platform-specific
# Node and Voice may run on separate booked Windows guests. Pass their persistent evidence
# directories to Combine, or use All on a guest provisioned for both rows.
param(
    [ValidateSet('All','Node','Voice','Combine')][string]$Part = 'All',
    [string]$NodeEvidence,
    [string]$VoiceEvidence
)

. (Join-Path $env:RUN_REPO 'runs/windows-replay.ps1')

function Invoke-VoiceStart([string]$Phase, [string]$Exe, [string]$Model, [string]$Data, [string]$Python) {
    $marker = Join-Path $Data 'gpu-fault.marker'
    $markerBefore = Test-Path -LiteralPath $marker
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    try { $port = $listener.LocalEndpoint.Port }
    finally { $listener.Stop() }
    $origin = "http://$([Net.IPAddress]::Loopback):$port"
    $errLog = Join-Path $fixture "$Phase.stderr"
    $outLog = Join-Path $fixture "$Phase.stdout"
    $arguments = @('--port', $port, '--model', ('"{0}"' -f $Model), '--data', ('"{0}"' -f $Data), '--device', 'auto')
    $process = Start-Process -FilePath $Exe -NoNewWindow -PassThru -ArgumentList $arguments -RedirectStandardError $errLog -RedirectStandardOutput $outLog
    try {
        $health = $null
        $ready = [Diagnostics.Stopwatch]::StartNew()
        while (!$health -and !$process.HasExited -and $ready.Elapsed.TotalSeconds -lt 60) {
            try { $health = Invoke-RestMethod "$origin/health" -TimeoutSec 3 -NoProxy }
            catch { Start-Sleep -Milliseconds 250 }
        }
        if (!$health) { throw "Voice sidecar was not ready on the $Phase start" }
        $answered = $false
        try {
            Invoke-ReplayCommand "$Phase-transcription.log" $Python @(
                (Join-Path $source 'runs/4785-transcribe.py'), (Join-Path $source 'tests'), $origin)
            $answered = $true
        } catch { Write-Host "Transcription command failed on the $Phase start (see evidence)" }
        # The original soak recorded faults up to 17 seconds after the request.
        [void]$process.WaitForExit(25000)
        $faults = @(Select-String -LiteralPath $errLog -Pattern 'recent run faulted in the GPU path|using CPU|VK_ERROR_[A-Z_]+|access violation|GPU inference failed' -AllMatches |
            ForEach-Object { $_.Matches.Value } | Sort-Object -Unique)
        @{
            ready = $true; backend = $health.backend; answered = $answered; running = !$process.HasExited
            markerBefore = $markerBefore; marker = (Test-Path -LiteralPath $marker); observations = $faults
        }
    } finally {
        if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
        $process.Dispose()
    }
}

Invoke-Replay 4785 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=clean-install,gpu' {
    if ($Part -ne 'Combine') {
        Assert-WindowsX64
        $kit = Get-WindowsKit
    }
    $shell = (Get-Process -Id $PID).Path
    $nodeProof = Join-Path $source 'tests/windows/node-proof.ps1'

    if ($Part -in @('All','Node')) {
        Assert-WindowsGuest -Elevated
        $assets = Join-Path $kit 'assets'
        $null = Require-RunFile (Join-Path $assets 'SHA256SUMS.sig') 'release-signed Windows node assets are missing'
        if (!$env:RUN_CANDIDATE_VERSION) { Block-Run 'Windows release version is required' }
        $models = Join-Path $env:ProgramData 'Ragon/models'
        foreach ($model in @('Qwen3.8-27B-NVFP4','qwen3.8-27b-dflash2-nvfp4-scalesearch','qwen3.8-27b-sparse-head')) {
            if (!(Test-Path -LiteralPath (Join-Path $models $model) -PathType Container)) {
                Block-Run 'the node model, drafter and sparse-head snapshots must be staged'
            }
        }
        if (!(Test-Path -LiteralPath (Join-Path $env:SystemRoot 'System32/OpenSSH/sshd.exe')) -and
            !(Get-Command sshd.exe -CommandType Application -ErrorAction SilentlyContinue)) {
            Block-Run 'OpenSSH Server is required for the rollback proof'
        }
        if ((Get-Service -Name 'ragon-node' -ErrorAction SilentlyContinue) -or
            (Get-LocalUser -Name 'RagonJob' -ErrorAction SilentlyContinue) -or
            (Test-Path -LiteralPath (Join-Path $env:ProgramFiles 'Ragon')) -or
            (Test-Path -LiteralPath (Join-Path $env:SystemDrive 'Ragon'))) {
            Block-Run 'a disposable guest with no existing Windows node install is required'
        }
        $record = Join-Path $evidence 'node-proof.json'
        Invoke-ReplayCommand 'node-live.log' $shell @('-NoProfile','-NonInteractive','-File',$nodeProof,
            '-Mode','run','-Assets',$assets,'-Version',$env:RUN_CANDIDATE_VERSION,'-Work',$fixture,'-RecordPath',$record)
        Invoke-ReplayCommand 'node-grade.log' $shell @('-NoProfile','-NonInteractive','-File',$nodeProof,
            '-Mode','grade','-RecordPath',$record)
        @{ head = $env:RUN_HEAD; hash = (Get-FileHash -LiteralPath $record).Hash } |
            ConvertTo-Json | Set-Content -LiteralPath (Join-Path $evidence 'node-head.json')
        if ($Part -eq 'Node') { Block-Run 'node row passed; combine it with the older-driver voice row' }
    }

    if ($Part -in @('All','Voice')) {
        $voice = Require-RunFile (Join-Path $kit 'bin/voice/ragon-voice.exe') 'candidate Vulkan voice sidecar is missing'
        $model = Require-RunFile $env:RUN_VOICE_MODEL_FILE 'voice transcription model is missing'
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python.exe' }
        if (!(Get-Command $python -CommandType Application -ErrorAction SilentlyContinue)) {
            Block-Run 'Python is required for the speech conformance client'
        }
        $adapters = @(Get-CimInstance Win32_VideoController | Where-Object {
            $_.Name -match 'AMD|Radeon' -and [version]$_.DriverVersion -lt [version]'32.0.32015.7029'
        } | Select-Object Name, DriverVersion)
        if (!$adapters.Count -or !$env:RUN_VULKAN_DRIVER -or $env:RUN_VULKAN_DRIVER -notin $adapters.DriverVersion) {
            Block-Run 'the original booked older-driver AMD Vulkan fixture is required'
        }
        $data = [IO.Directory]::CreateDirectory((Join-Path $fixture 'voice-data')).FullName
        $first = Invoke-VoiceStart 'first' $voice $model $data $python
        $next = Invoke-VoiceStart 'restart' $voice $model $data $python
        @{
            head = $env:RUN_HEAD; build = (Get-FileHash -LiteralPath $voice).Hash
            input = (Get-FileHash -LiteralPath (Join-Path $source 'tests/data/sidecar_conformance/check.wav')).Hash
            adapters = $adapters; first = $first; restart = $next
        } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $evidence 'voice-restart.json')
        Assert-VoiceReplay $first $next
        if ($Part -eq 'Voice') { Block-Run 'voice row passed; combine it with the signed node proof' }
    }

    if ($Part -eq 'Combine') {
        if (!$NodeEvidence -or !$VoiceEvidence) { Block-Run 'both Windows row evidence directories are required' }
        $nodeHead = Get-Content -LiteralPath (Require-RunFile (Join-Path $NodeEvidence 'node-head.json') 'signed node receipt is missing') -Raw | ConvertFrom-Json
        $record = Require-RunFile (Join-Path $NodeEvidence 'node-proof.json') 'signed node record is missing'
        $voiceRecord = Require-RunFile (Join-Path $VoiceEvidence 'voice-restart.json') 'voice restart record is missing'
        $voice = Get-Content -LiteralPath $voiceRecord -Raw | ConvertFrom-Json
        if ($nodeHead.head -cne $env:RUN_HEAD -or $voice.head -cne $env:RUN_HEAD -or
            (Get-FileHash -LiteralPath $record).Hash -cne $nodeHead.hash) {
            throw 'Windows row receipts must cover the same requested product head'
        }
        if ((Get-Content -LiteralPath $record -Raw | ConvertFrom-Json).mode -cne 'run') {
            throw 'Windows node receipt must come from the release-signed live run'
        }
        Invoke-ReplayCommand 'node-grade.log' $shell @('-NoProfile','-NonInteractive','-File',$nodeProof,
            '-Mode','grade','-RecordPath',$record)
        Assert-VoiceReplay $voice.first $voice.restart
        Copy-Item -LiteralPath $record,$voiceRecord -Destination $evidence
    }
}
