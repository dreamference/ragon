# est_minutes=12 needs=none platform=windows scope=platform-specific tools=cargo,git,tar.exe,pytest,ruff.exe
# RUN_KIT: the Windows x64 kit of the same head. Its ragon.exe is the sandbox that is run.
# covers: The delegate crate's own Windows tests, then project Ruff and pytest in the kit's real sandbox, from a folder whose name holds a space, a quote, an ampersand and a percent sign.
# The sandbox is the unelevated one in a home of its own: no account and no policy of the machine is made.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
Invoke-IssueRun '6128' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $kit = Require-Kit
    $ragon = @('bin', 'App/resources', 'desktop/App/resources', 'desktop/resources', 'resources', '.') |
        ForEach-Object { Join-Path $kit "$_/ragon.exe" } |
        Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    if (!$ragon) {
        # A kit that was not installed holds the launcher packed, as a release does.
        $packed = Join-Path $kit 'ragon-x86_64-pc-windows-msvc.gz'
        if (!(Test-Path -LiteralPath $packed -PathType Leaf)) { throw 'No ragon.exe in RUN_KIT' }
        $ragon = Join-Path (New-Item -ItemType Directory -Path (Join-Path $fixture 'bin')).FullName 'ragon.exe'
        $from = [IO.Compression.GZipStream]::new([IO.File]::OpenRead($packed), [IO.Compression.CompressionMode]::Decompress)
        $to = [IO.File]::Create($ragon)
        try { $from.CopyTo($to) } finally { $to.Dispose(); $from.Dispose() }
    }

    $checkout = Copy-RunSource @('ragon-rs')
    Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
    $manifest = Join-Path $checkout 'ragon-rs/delegate/Cargo.toml'
    foreach ($testName in @('exec::tests::a_windows_without_sh_and_true_runs_what_the_sandbox_is_asked_for',
            'exec::tests::on_windows_the_sandbox_is_asked_for_windows_own_programs',
            'task::tests::the_findings_at_head_come_without_a_posix_shell',
            'task::tests::a_file_at_head_that_cannot_be_read_is_no_new_file',
            'task::tests::a_ruff_that_did_not_check_the_file_at_head_gives_no_findings',
            'task::tests::the_gate_rejects_an_error_from_working_tree_ruff',
            'task::tests::venv_tool_finds_the_windows_environment')) {
        $log = ($testName -split '::')[-1] + '.log'
        Invoke-Logged $log cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact')
        $testLog = Join-Path $evidence $log
        if (!(Select-String -Path $testLog -SimpleMatch -Quiet "test $testName ... ok") -or
            !(Select-String -Path $testLog -Pattern '^test result: ok\. 1 passed; 0 failed; 0 ignored;' -Quiet)) {
            throw "Expected $testName to pass"
        }
    }
    Invoke-Logged 'build.log' cargo @('build', '--manifest-path', $manifest, '--bin', 'ragon-delegate')
    $delegate = Join-Path $checkout 'ragon-rs/delegate/target/debug/ragon-delegate.exe'

    # Create the environment in the main checkout. The linked worktree holds only test source.
    $main = (New-Item -ItemType Directory -Path (Join-Path $fixture 'main')).FullName
    $folder = "R&D it's 100% here"
    $tests = (New-Item -ItemType Directory -Path (Join-Path $main "$folder/tests")).FullName
    [IO.File]::WriteAllText((Join-Path $tests 'test_probe.py'),
        "def test_passes():`n    assert True`n`ndef test_fails():`n    assert False`n")
    [IO.File]::WriteAllText((Join-Path $main '.gitignore'), "/.venv/`n")
    $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
    $python = (Get-Command $python -CommandType Application).Source
    $ruff = (Get-Command 'ruff.exe' -CommandType Application).Source
    $venv = Join-Path $main '.venv'
    Invoke-Logged 'venv.log' $python @('-m', 'venv', '--without-pip', '--system-site-packages', $venv)
    Invoke-Logged 'venv-pytest.log' (Join-Path $venv 'Scripts/python.exe') @('-m', 'pytest', '--version')
    $git = @('-C', $main, '-c', 'user.name=t', '-c', "user.email=$([guid]::NewGuid().ToString('N'))")
    Invoke-Logged 'git-init.log' git ($git + @('init', '-q'))
    Invoke-Logged 'git-add.log' git ($git + @('add', '-A'))
    Invoke-Logged 'git-commit.log' git ($git + @('commit', '-q', '-m', 'base'))
    $worktree = Join-Path $fixture 'wt'
    Invoke-Logged 'git-worktree.log' git ($git + @('worktree', 'add', '-q', '--detach', $worktree))

    $codexHome = $env:CODEX_HOME
    $env:CODEX_HOME = (New-Item -ItemType Directory -Path (Join-Path $fixture 'home')).FullName
    [IO.File]::WriteAllText((Join-Path $env:CODEX_HOME 'config.toml'), "[windows]`nsandbox = `"unelevated`"`n")
    $env:DREAMFERENCE_DELEGATE_RAGON = $ragon
    $env:RUN_6128_RUFF = $ruff
    $oldPath = $env:PATH
    try {
        # Keep Git and the build tools available, but remove every directory providing Python or Ruff.
        $env:PATH = (($oldPath -split ';') | Where-Object {
            $dir = $_.Trim('"')
            $dir -and !(Test-Path -LiteralPath (Join-Path $dir 'python.exe')) -and
                !(Test-Path -LiteralPath (Join-Path $dir 'python3.exe')) -and
                !(Test-Path -LiteralPath (Join-Path $dir 'ruff.exe'))
        }) -join ';'
        foreach ($name in @('python', 'python3', 'ruff')) {
            if (Get-Command $name -CommandType Application -ErrorAction SilentlyContinue) {
                throw "$name is still on PATH"
            }
        }
        # The test makes its own checkout and sends the file at HEAD through the sandbox.
        $testName = 'task::tests::the_findings_at_head_come_through_the_real_sandbox'
        Invoke-Logged 'sandbox-baseline.log' cargo @('test', '--manifest-path', $manifest, '--lib', $testName, '--', '--exact', '--ignored')
        if (!(Select-String -Path (Join-Path $evidence 'sandbox-baseline.log') -SimpleMatch -Quiet "test $testName ... ok")) {
            throw "Expected $testName to pass"
        }
        foreach ($case in @(@('test_passes', 0), @('test_fails', 1))) {
            $log = Join-Path $evidence "sandbox-$($case[0]).log"
            $preference = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                & $delegate run_test pytest "tests/test_probe.py::$($case[0])" --worktree $worktree --cwd $folder --timeout 300 2>&1 |
                    ForEach-Object { "$_" } | Set-Content -Encoding utf8 -Path $log
            } finally {
                $ErrorActionPreference = $preference
            }
            $said = Get-Content -LiteralPath $log -Raw
            $summary = if ($case[1] -eq 0) { '1 passed' } else { '1 failed' }
            if ($said -notmatch ('"exit_code":\s*' + $case[1] + '\b') -or !$said.Contains($summary)) {
                Write-Host $said
                throw "$($case[0]) did not end with exit code $($case[1]) in the sandbox"
            }
        }
    } finally {
        $env:PATH = $oldPath
        $env:RUN_6128_RUFF = $null
        $env:CODEX_HOME = $codexHome
        $env:DREAMFERENCE_DELEGATE_RAGON = $null
    }
}
