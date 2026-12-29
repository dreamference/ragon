# est_minutes=70 needs=gpu platform=windows scope=platform-specific
# covers: the MSVC build of the voice sidecar and its first transcription on an AMD driver older than 32.0.32015.7029, with a fresh data folder. A box with a newer driver cannot show the fault and fails this run at once.
# The Windows kit has no sidecars, so this builds the voice sidecar from RUN_REPO and does not read RUN_KIT. It needs MSVC, CMake, Python and the Vulkan SDK.
# RAGON_VOICE_MODEL_FILE and RAGON_VCPKG_ROOT name inputs that are already on the box; without them both are downloaded.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

function Build-Voice([string]$Short) {
    if (!$env:VULKAN_SDK) { throw 'VULKAN_SDK is not set: the voice build needs the Vulkan SDK' }
    $model = $env:RAGON_VOICE_MODEL_FILE
    if (!$model) {
        $models = Join-Path $fixture 'models'
        Invoke-Logged 'model.log' python.exe @((Join-Path $source 'scripts/windows_sidecars.py'), 'fetch', 'voice', '--out', $models)
        $model = Join-Path $models 'ggml-small.bin'
    }
    $vcpkg = $env:RAGON_VCPKG_ROOT
    if (!$vcpkg) {
        $vcpkg = Join-Path $Short 'vcpkg'
        $pins = Get-Content -LiteralPath (Join-Path $source 'sidecars/voice/vcpkg.json') -Raw | ConvertFrom-Json
        Invoke-Logged 'vcpkg-clone.log' git.exe @('clone', '--quiet', '--filter=blob:none', '--no-checkout', 'https://github.com/microsoft/vcpkg', $vcpkg)
        Invoke-Logged 'vcpkg-checkout.log' git.exe @('-C', $vcpkg, 'checkout', '--quiet', $pins.'builtin-baseline')
        Invoke-Logged 'vcpkg-bootstrap.log' (Join-Path $vcpkg 'bootstrap-vcpkg.bat') @('-disableMetrics')
    }
    $stage = Join-Path $fixture 'stage'
    Invoke-Logged 'voice-build.log' powershell.exe @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass',
        '-File', (Join-Path $source 'sidecars/voice/build.ps1'), '-ModelFile', $model, '-Stage', $stage,
        '-VcpkgRoot', $vcpkg, '-Build', (Join-Path $Short 'b'))
    $stage
}

function Get-VoiceHealth([string]$Origin) {
    Invoke-RestMethod "$Origin/health" -TimeoutSec 5 -NoProxy
}

Invoke-IssueRun '64' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=gpu' {
    $adapters = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'AMD|Radeon' })
    $adapters | ForEach-Object { Write-Host "adapter=$($_.Name) driver=$($_.DriverVersion)" }
    $older = @($adapters | Where-Object { [version]$_.DriverVersion -lt [version]'32.0.32015.7029' })
    if (!$older) { throw 'This run needs an AMD driver older than 32.0.32015.7029' }

    # MSBuild stops at 260 characters, so the build folder has a short path of its own.
    $short = (New-Item -ItemType Directory -Path "C:\vb64-$PID").FullName
    try {
        $stage = Build-Voice $short
    } finally {
        Remove-Item -LiteralPath $short -Recurse -Force
    }
    $voice = Join-Path $stage 'bin/voice/ragon-voice.exe'
    $model = Join-Path $stage 'models/ggml-small.bin'

    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $listener.Stop()
    $origin = "http://127.0.0.1:$port"
    $data = (New-Item -ItemType Directory -Path (Join-Path $fixture 'voice-data')).FullName
    $log = Join-Path $evidence 'voice.stderr.log'
    $started = Get-Date
    $process = Start-Process -FilePath $voice -NoNewWindow -PassThru -ArgumentList @(
        '--port', $port, '--model', "`"$model`"", '--data', "`"$data`"", '--device', 'auto'
    ) -RedirectStandardOutput (Join-Path $evidence 'voice.stdout.log') -RedirectStandardError $log
    try {
        $before = $null
        $deadline = [Diagnostics.Stopwatch]::StartNew()
        while (!$before -and !$process.HasExited -and $deadline.Elapsed.TotalSeconds -lt 60) {
            try { $before = Get-VoiceHealth $origin } catch { Start-Sleep -Milliseconds 250 }
        }
        if (!$before) { throw 'The voice sidecar did not become ready' }
        Write-Host "backend-before=$($before.backend)"

        # The request goes out whatever the backend is, so a build without the fix shows its fault here.
        $request = Join-Path $fixture 'first-request.py'
        @'
import sys

sys.path.insert(0, sys.argv[1])
import sidecar_conformance as sc

cases = sc.load()["sidecars"]["speech"]["cases"]
case = next(case for case in cases if case["name"] == "transcription")
status, body = sc.request(sys.argv[2], case)
print(f"first-request={status}")
sc.check_case(status, body, case)
'@ | Set-Content -Encoding utf8 -Path $request
        & python.exe $request (Join-Path $source 'tests') $origin 2>&1 |
            Tee-Object -FilePath (Join-Path $evidence 'request.log') | Out-Host
        $answered = $LASTEXITCODE -eq 0

        # Windows recorded earlier crashes up to 17 seconds after the request.
        Start-Sleep -Seconds 25
        $processId = '0x0*{0:x}\b' -f $process.Id
        $crashes = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000; StartTime = $started } `
                -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'ragon-voice\.exe' -and $_.Message -match $processId })
        $crashes | ForEach-Object { $_.Message } | Set-Content -Encoding utf8 -Path (Join-Path $evidence 'crashes.log')
        $text = Get-Content -LiteralPath $log -Raw
        Write-Host $text
        if ($crashes) { throw "Windows recorded $($crashes.Count) voice crash(es) (see crashes.log)" }
        if ($text -match 'faulted|GPU inference failed') { throw 'The first transcription faulted on the GPU path' }
        if (Test-Path -LiteralPath (Join-Path $data 'gpu-fault.marker')) { throw 'A GPU fault marker was left' }
        if ($process.HasExited) { throw "The voice sidecar exited with $($process.ExitCode)" }
        if (!$answered) { throw 'The first transcription was not answered correctly (see request.log)' }
        $after = Get-VoiceHealth $origin
        if ($before.backend -cne 'cpu' -or $after.backend -cne 'cpu') {
            throw "Expected CPU before and after, got $($before.backend) and $($after.backend)"
        }
        $named = $older | Where-Object { $text.Contains("AMD driver $($_.DriverVersion) is not known to transcribe on Vulkan") }
        if (!$named) { throw 'The sidecar did not name the installed AMD driver as its reason for using CPU' }
    } finally {
        if (!$process.HasExited) {
            $process.Kill()
            $process.WaitForExit(10000) | Out-Null
        }
        $process.Dispose()
    }
}
