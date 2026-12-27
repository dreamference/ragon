# est_minutes=30 needs=none platform=windows scope=platform-specific
# covers: Windows due-time scheduling, source service registration, and an edit through the kit's launcher and runner. Checks refusal without a scheduler. The installed scheduler tick, ragon web start and its sign-in task, and the Mac run are separate.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
$runRoot = Join-Path ([IO.Path]::GetTempPath()) 'coord-run'

function Get-RunSmokeServices {
    Get-CimInstance Win32_Service -Filter "Name LIKE 'RagonAutomationsSmoke%'"
}

function Remove-RunSmokeService($Service, [string]$FixturePattern) {
    if ($Service.Name -notmatch '^RagonAutomationsSmoke([1-9][0-9]{0,9})$') { return }
    $testPid = $Matches[1]
    if ($Service.PathName -notmatch ('^"(' + $FixturePattern + ')\\ragon smoke [^\\"]+\\bin\\ragon-automations-serve\.exe" --service ')) {
        return
    }
    $testImage = Join-Path $Matches[1] 'target/release/deps'
    # A reused PID is fine when its current image is known to be outside this fixture.
    $process = Get-CimInstance Win32_Process -Filter "ProcessId = $testPid"
    if ($process -and (!$process.ExecutablePath -or
        $process.ExecutablePath.StartsWith($testImage + '\', [StringComparison]::OrdinalIgnoreCase))) {
        return
    }

    # Delete first so the SCM cannot restart the service after failure.
    $name = $Service.Name
    & sc.exe delete $name | Out-Null
    if ($LASTEXITCODE -eq 1060) { return }
    if ($LASTEXITCODE -notin @(0, 1072)) { throw "Could not delete test service $name (sc.exe exit $LASTEXITCODE)" }
    & sc.exe stop $name | Out-Null
    if ($LASTEXITCODE -notin @(0, 1060, 1062, 1072)) {
        throw "Could not stop test service $name (sc.exe exit $LASTEXITCODE)"
    }
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        & sc.exe query $name | Out-Null
        if ($LASTEXITCODE -eq 1060) {
            Write-Host "Removed test service $name"
            return
        }
        Start-Sleep -Milliseconds 200
    } while ($deadline.Elapsed.TotalSeconds -lt 30)
    throw "Test service $name stayed registered"
}

function Invoke-SchedulerServiceProof([string[]]$Scheduler) {
    $service = 'windows_service_registration_records_one_run'
    $buildLog = Join-Path $evidence 'service-build.jsonl'
    & cargo.exe @Scheduler --no-run --message-format=json > $buildLog 2> (Join-Path $evidence 'service-build.log')
    if ($LASTEXITCODE -ne 0) { throw 'Could not build the scheduler service test (see service-build.log)' }
    $artifacts = @(Get-Content -LiteralPath $buildLog | ConvertFrom-Json -AsHashtable | Where-Object {
        $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'scheduler' -and $_.profile.test -and $_.executable
    })
    if ($artifacts.Count -ne 1) { throw 'Expected one scheduler test executable' }

    $log = Join-Path $evidence 'service.log'
    $test = Start-Process -FilePath $artifacts[0].executable -ArgumentList @($service, '--ignored', '--exact', '--nocapture') `
        -NoNewWindow -PassThru -RedirectStandardOutput $log -RedirectStandardError (Join-Path $evidence 'service.stderr.log')
    try {
        $test.WaitForExit()
        if ($test.ExitCode -ne 0) { throw 'The scheduler service test failed (see service.log and service.stderr.log)' }
        Assert-CargoPass 'service.log' $service
    } finally {
        $name = "RagonAutomationsSmoke$($test.Id)"
        try {
            Get-CimInstance Win32_Service -Filter "Name = '$name'" | ForEach-Object {
                Remove-RunSmokeService $_ ([regex]::Escape($fixture))
            }
        } finally {
            $test.Dispose()
        }
    }
}

Invoke-IssueRun '1350' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $ragon = $null
    foreach ($folder in @('bin', '.', 'App/resources', 'desktop/App/resources', 'desktop/resources')) {
        $bin = Join-Path $kit $folder
        $candidate = Join-Path $bin 'ragon.exe'
        if ((Test-Path -LiteralPath $candidate -PathType Leaf) -and
            (Test-Path -LiteralPath (Join-Path $bin 'ragon-automation-run-one.exe') -PathType Leaf)) {
            $ragon = $candidate
            break
        }
    }
    if (!$ragon) { throw 'Required launcher and automation runner are missing from the kit' }
    $homeDir = Join-Path $env:USERPROFILE '.ragon'
    if (!(Test-Path -LiteralPath (Join-Path $homeDir '.sandbox/setup_marker.json') -PathType Leaf) -or
        !(Test-Path -LiteralPath (Join-Path $homeDir '.sandbox-secrets/sandbox_users.json') -PathType Leaf)) {
        throw 'The Windows run account needs an existing sandbox setup'
    }

    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    try {
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            throw 'The Windows scheduler service test requires an administrator'
        }
    } finally {
        $identity.Dispose()
    }

    # The SCM keeps the image path even if the runner has already removed the work folder.
    $runFixture = [regex]::Escape($runRoot.TrimEnd('\')) + '\\r1350-windows-[0-9a-f]{12}-[0-9]+\.[0-9]+\\work\\fixture-[0-9a-f-]{36}'
    if ($fixture -notmatch ('^' + $runFixture + '$')) {
        throw 'The Windows scheduler service test requires a coord-run work folder'
    }
    Get-RunSmokeServices | ForEach-Object { Remove-RunSmokeService $_ $runFixture }

    $checkout = Copy-RunSource @('ragon-rs', 'contracts/ragon-rs-automations/v1', 'desktop/electron', 'desktop/shared')
    Push-Location (Join-Path $checkout 'desktop/electron')
    try {
        Install-Js 'electron-deps.log'
        $selection = 'refuses a new automation, which nothing here would run'
        $report = Join-Path $evidence 'refusal.json'
        Invoke-Logged 'refusal.log' npm.cmd @('test', '--', 'src/automations.real.test.ts', '-t', $selection,
            '--reporter=json', "--outputFile=$report")
        Assert-TestCount 'refusal.json' 2 -Selection $selection
    } finally {
        Pop-Location
    }

    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_BUILD_JOBS = '2'
    $env:AGREED_INTERFACE = 'ragon-rs-automations@1'
    $env:AGREED_INTERFACE_IMPL = 'real'
    Push-Location (Join-Path $checkout 'ragon-rs')
    try {
        # The automation crates build independently of the launcher workspace.
        Remove-Item -LiteralPath 'Cargo.toml' -Force
        $scheduler = @('test', '--release', '-j', '2', '--manifest-path', 'automations-sched/Cargo.toml', '--test', 'scheduler')
        if (Test-Path -LiteralPath 'automations-sched/Cargo.lock' -PathType Leaf) { $scheduler += '--locked' }
        $runnerTest = @('test', '--release', '-j', '2', '--manifest-path', 'automations-runner/Cargo.toml',
            '--test', 'scheduled_app_server')
        if (Test-Path -LiteralPath 'automations-runner/Cargo.lock' -PathType Leaf) { $runnerTest += '--locked' }
        $due = 'off_across_one_due_time_gives_one_catch_up'
        Invoke-Logged 'due.log' cargo.exe ($scheduler + @($due, '--', '--exact'))
        Assert-CargoPass 'due.log' $due

        Invoke-SchedulerServiceProof $scheduler

        # On Windows this test normally launches the source-built runner. Use the
        # adjacent kit runner in the disposable copy so the edit exercises both kit binaries.
        $testPath = Join-Path (Get-Location).Path 'automations-runner/tests/scheduled_app_server.rs'
        $text = [IO.File]::ReadAllText($testPath)
        $built = 'Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"))'
        if ([regex]::Matches($text, [regex]::Escape($built)).Count -ne 1) {
            throw 'The Windows scheduled edit fixture has changed'
        }
        $runner = Join-Path (Split-Path -Parent $ragon) 'ragon-automation-run-one.exe'
        [IO.File]::WriteAllText($testPath, $text.Replace($built,
            'Command::new(std::env::var_os("RAGON_PROOF_RUNNER").expect("set the kit runner"))'))
        $env:RAGON_PROOF_RUNNER = $runner
        $env:RAGON_BIN = $ragon
        $edit = 'scheduled_cron_edits_its_worktree_through_the_real_app_server'
        Invoke-Logged 'app-server.log' cargo.exe ($runnerTest + @($edit, '--', '--ignored', '--exact', '--nocapture'))
        Assert-CargoPass 'app-server.log' $edit
    } finally {
        Pop-Location
    }
}
