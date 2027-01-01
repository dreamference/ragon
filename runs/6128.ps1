# est_minutes=12 needs=none platform=windows scope=platform-specific tools=cargo,git,tar.exe
# covers: The delegate crate's own Windows tests, then `run_test` in the kit's real sandbox, from a folder whose name holds a space, a quote, an ampersand and a percent sign.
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
            'task::tests::the_findings_at_head_come_without_a_posix_shell')) {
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

    # A linked worktree with a crate of its own in an awkward folder.
    $main = (New-Item -ItemType Directory -Path (Join-Path $fixture 'main')).FullName
    $folder = "R&D it's 100% here"
    $src = (New-Item -ItemType Directory -Path (Join-Path $main "$folder/src")).FullName
    [IO.File]::WriteAllText((Join-Path $main "$folder/Cargo.toml"),
        "[package]`nname = `"probe`"`nversion = `"0.1.0`"`nedition = `"2021`"`n")
    [IO.File]::WriteAllText((Join-Path $src 'lib.rs'),
        "#[test]`nfn it_passes() {}`n#[test]`nfn it_fails() { panic!() }`n")
    $git = @('-C', $main, '-c', 'user.name=t', '-c', 'user.email=t@example.com')
    Invoke-Logged 'git-init.log' git ($git + @('init', '-q'))
    Invoke-Logged 'git-add.log' git ($git + @('add', '-A'))
    Invoke-Logged 'git-commit.log' git ($git + @('commit', '-q', '-m', 'base'))
    $worktree = Join-Path $fixture 'wt'
    Invoke-Logged 'git-worktree.log' git ($git + @('worktree', 'add', '-q', '--detach', $worktree))

    $codexHome = $env:CODEX_HOME
    $env:CODEX_HOME = (New-Item -ItemType Directory -Path (Join-Path $fixture 'home')).FullName
    [IO.File]::WriteAllText((Join-Path $env:CODEX_HOME 'config.toml'), "[windows]`nsandbox = `"unelevated`"`n")
    $env:DREAMFERENCE_DELEGATE_RAGON = $ragon
    try {
        foreach ($case in @(@('it_passes', 0), @('it_fails', 101))) {
            $log = Join-Path $evidence "sandbox-$($case[0]).log"
            $preference = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            try {
                & $delegate run_test cargo $case[0] --worktree $worktree --cwd $folder --timeout 300 2>&1 |
                    ForEach-Object { "$_" } | Set-Content -Encoding utf8 -Path $log
            } finally {
                $ErrorActionPreference = $preference
            }
            $said = Get-Content -LiteralPath $log -Raw
            if ($said -notmatch ('"exit_code":\s*' + $case[1] + '\b')) {
                Write-Host $said
                throw "$($case[0]) did not end with exit code $($case[1]) in the sandbox"
            }
        }
    } finally {
        $env:CODEX_HOME = $codexHome
        $env:DREAMFERENCE_DELEGATE_RAGON = $null
    }
}
