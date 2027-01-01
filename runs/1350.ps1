# est_minutes=30 needs=none platform=windows scope=platform-specific tools=cargo.exe,npm.cmd,disposable-windows-vm
# covers: Windows due-time scheduling, source service registration, and an edit through the kit's launcher and runner. Checks refusal without a scheduler. The installed scheduler tick, ragon web start and its sign-in task, and the Mac run are separate.
# The caller must discard this Windows VM even if the proof fails: setup provisions machine-wide
# accounts and network policy. Without RUN_DISPOSABLE_WINDOWS=1 common.ps1 reports
# disposable-windows-vm as a missing tool, so the run waits and nothing is touched.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

function Remove-RunSmokeService($Service, [string]$FixturePattern) {
    if ($Service.Name -notmatch '^RagonAutomationsSmoke([1-9][0-9]{0,9})$') { return }
    $testPid = $Matches[1]
    if ($Service.PathName -notmatch ('^"' + $FixturePattern + '\\ragon smoke [^\\"]+\\bin\\ragon-automations-serve\.exe" --service ')) {
        return
    }
    # Be conservative about reused PIDs. A live process can still own the service.
    if (Get-CimInstance Win32_Process -Filter "ProcessId = $testPid") { return }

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
    # This test runs outside cargo and builds the runner itself. With no toolchain named, rustup follows
    # a crate's own rust-toolchain.toml there and replaces the compiler in the middle of the build.
    if (!$env:RUSTUP_TOOLCHAIN -and (Get-Command -Name rustup.exe -CommandType Application -ErrorAction SilentlyContinue)) {
        $active = "$(& rustup.exe show active-toolchain)"
        if ($LASTEXITCODE -ne 0 -or !$active) { throw 'rustup names no active toolchain' }
        $env:RUSTUP_TOOLCHAIN = ($active -split '\s')[0]
    }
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
    if (!(Test-Path -LiteralPath (Join-Path $bin 'codex-windows-sandbox-setup.exe') -PathType Leaf) -or
        !(Test-Path -LiteralPath (Join-Path $bin 'codex-command-runner.exe') -PathType Leaf)) {
        throw 'The selected kit launcher needs its adjacent Windows sandbox helpers'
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

    # Protect existing accounts even if a caller marks an installed VM disposable.
    if (Get-CimInstance Win32_UserAccount -Filter "LocalAccount = TRUE AND (Name = 'CodexSandboxOffline' OR Name = 'CodexSandboxOnline')") {
        throw 'The disposable Windows VM already has sandbox accounts'
    }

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

        # Point the copied test at the exact home the kit provisions. The test
        # normally copies sandbox files from the installed profile into its home.
        $testPath = Join-Path (Get-Location).Path 'automations-runner/tests/scheduled_app_server.rs'
        $text = [IO.File]::ReadAllText($testPath).Replace("`r`n", "`n")
        $installedSetup = @'
    let own = Path::new(&std::env::var_os("USERPROFILE").unwrap()).join(".ragon");
    for file in [".sandbox/setup_marker.json", ".sandbox-secrets/sandbox_users.json"] {
        fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        fs::copy(own.join(file), home.join(file)).expect("set the Windows sandbox up first");
    }
'@
        $replacements = [ordered]@{
            'let home = fixture.path().join("home");' = 'let home = std::path::PathBuf::from(std::env::var_os("RAGON_PROOF_HOME").expect("set the provisioned proof home"));'
            'fs::create_dir(&home).unwrap();' = 'assert!(home.is_dir(), "the provisioned proof home must exist");'
            'Command::new(env!("CARGO_BIN_EXE_ragon-automation-run-one"))' = 'Command::new(std::env::var_os("RAGON_PROOF_RUNNER").expect("set the kit runner"))'
        }
        $replacements.Add($installedSetup.Replace("`r`n", "`n"), '    assert!(home.join(".sandbox/setup_marker.json").is_file());')
        foreach ($original in $replacements.Keys) {
            if ([regex]::Matches($text, [regex]::Escape($original)).Count -ne 1) {
                throw 'The Windows scheduled edit fixture has changed'
            }
            $text = $text.Replace($original, $replacements[$original])
        }
        [IO.File]::WriteAllText($testPath, $text)

        $env:RAGON_PROOF_HOME = (New-Item -ItemType Directory -Path (Join-Path $fixture 'automation-home')).FullName
        $savedCodexHome = $env:CODEX_HOME
        try {
            # Scope both the launcher startup and provisioning to the proof home.
            $env:CODEX_HOME = $env:RAGON_PROOF_HOME
            Invoke-Logged 'sandbox-setup.log' $ragon @('sandbox', 'setup', '--elevated', '--current-user',
                '--codex-home', $env:RAGON_PROOF_HOME)
        } finally {
            $env:CODEX_HOME = $savedCodexHome
        }
        $env:RAGON_PROOF_RUNNER = Join-Path $bin 'ragon-automation-run-one.exe'
        $env:RAGON_BIN = $ragon
        $edit = 'scheduled_cron_edits_its_worktree_through_the_real_app_server'
        Invoke-Logged 'app-server.log' cargo.exe ($runnerTest + @($edit, '--', '--ignored', '--exact', '--nocapture'))
        Assert-CargoPass 'app-server.log' $edit
    } finally {
        Pop-Location
    }
}
