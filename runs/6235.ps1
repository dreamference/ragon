# est_minutes=15 needs=none platform=windows scope=platform-specific kit=none tools=cargo,git
$ErrorActionPreference = 'Stop'
$result = 'FAIL'
$work = $null
$head = $env:RUN_HEAD
try {
    if ($env:OS -ne 'Windows_NT') { throw 'Windows is required' }
    $repo = $env:RUN_REPO
    if (-not $repo) { $repo = Split-Path -Parent $PSScriptRoot }
    if (-not $head) {
        $head = (& git -C $repo rev-parse HEAD)
        if ($LASTEXITCODE -ne 0) { throw 'Set RUN_HEAD for a source export' }
    }
    $work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString())
    New-Item -ItemType Directory -Path $work | Out-Null
    $source = Join-Path $work 'ragon-rs'
    Copy-Item -LiteralPath (Join-Path $repo 'ragon-rs') -Destination $source -Recurse
    Remove-Item -LiteralPath (Join-Path $source 'Cargo.toml')
    if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $work 'target' }
    $jobs = $env:RUN_CARGO_JOBS
    if (-not $jobs) { $jobs = '4' }

    function Invoke-TimeoutTest($crate, $name) {
        $manifest = Join-Path $source "$crate/Cargo.toml"
        $cargo = (Get-Command cargo -CommandType Application).Source
        $log = Join-Path $work "$crate.log"
        $errors = Join-Path $work "$crate.stderr"
        $process = Start-Process -FilePath $cargo -NoNewWindow -Wait -PassThru `
            -ArgumentList @('test', '-j', $jobs, '--manifest-path', ('"' + $manifest + '"'),
                            '--lib', $name, '--', '--exact') `
            -RedirectStandardOutput $log -RedirectStandardError $errors
        $lines = Get-Content -LiteralPath $log
        $lines
        Get-Content -LiteralPath $errors
        if ($process.ExitCode -ne 0 -or $lines -cnotcontains "test $name ... ok" -or
            -not ($lines -match '^test result: ok\. 1 passed; 0 failed; 0 ignored;')) {
            throw "$crate timeout test did not pass exactly one case"
        }
    }

    Invoke-TimeoutTest 'desk' 'undo::git_store::git_reader_tests::git_reader_timeout_ends_the_descendant_on_windows'
    Invoke-TimeoutTest 'web' 'chat_repos::tests::a_timed_out_diff_ends_the_program_git_started'
    $result = 'PASS'
} catch {
    Write-Output $_.Exception.Message
} finally {
    if ($work) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
    Write-Output "RUN-RESULT issue=6235 result=$result platform=windows head=$head needs=none"
}
if ($result -eq 'PASS') { exit 0 }
exit 1
