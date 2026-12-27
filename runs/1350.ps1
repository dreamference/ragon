# est_minutes=30 needs=none platform=windows scope=platform-specific
# covers: Windows due-time scheduling, service registration and a scheduled edit through the kit's app-server. Also checks refusal on nodes without a scheduler. Mac is separate.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '1350' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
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
        $due = 'off_across_one_due_time_gives_one_catch_up'
        Invoke-Logged 'due.log' cargo.exe ($scheduler + @($due, '--', '--exact'))
        Assert-CargoPass 'due.log' $due

        $service = 'windows_service_registration_records_one_run'
        Invoke-Logged 'service.log' cargo.exe ($scheduler + @($service, '--', '--ignored', '--exact', '--nocapture'))
        Assert-CargoPass 'service.log' $service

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
        Invoke-Logged 'app-server.log' cargo.exe @('test', '--release', '-j', '2', '--manifest-path',
            'automations-runner/Cargo.toml', '--test', 'scheduled_app_server', $edit, '--', '--ignored', '--exact', '--nocapture')
        Assert-CargoPass 'app-server.log' $edit
    } finally {
        Pop-Location
    }
}
