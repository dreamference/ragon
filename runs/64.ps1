# est_minutes=5 needs=gpu platform=windows scope=platform-specific
# covers: the first transcription of the kit's voice sidecar on an AMD driver older than 32.0.32015.7029, with a fresh data folder. A box with a newer driver cannot show the fault and fails this run.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

function Find-KitFile([string]$Kit, [string]$Name) {
    $found = @(Get-ChildItem -LiteralPath $Kit -Recurse -File -Filter $Name)
    if ($found.Count -ne 1) { throw "Expected one $Name in the kit, found $($found.Count)" }
    $found[0].FullName
}

function Get-VoiceHealth([string]$Origin) {
    Invoke-RestMethod "$Origin/health" -TimeoutSec 5 -NoProxy
}

Invoke-IssueRun '64' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=gpu' {
    $kit = Require-Kit
    $voice = Find-KitFile $kit 'ragon-voice.exe'
    $model = Find-KitFile $kit 'ggml-small.bin'
    $adapters = @(Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'AMD|Radeon' })
    $adapters | ForEach-Object { Write-Host "adapter=$($_.Name) driver=$($_.DriverVersion)" }
    $older = @($adapters | Where-Object { [version]$_.DriverVersion -lt [version]'32.0.32015.7029' })
    if (!$older) { throw 'This run needs an AMD driver older than 32.0.32015.7029' }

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
        $crashes = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; Id = 1000; StartTime = $started } `
                -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'ragon-voice\.exe' })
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
