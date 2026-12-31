# est_minutes=200 needs=none platform=windows scope=platform-specific
# Work package #4938 on Windows: the programs from an ordinary account whose session came over ssh.
#
#   runs\4938.ps1                   the receipt: the session of an ordinary account that came over ssh. It may make no symbolic
#                                   link and follow no junction that it made itself (Windows 11 26H2)
#   runs\4938.ps1 -Part junctions   what needs a junction, or a daemon that outlives its start: an ordinary session at the machine
#                                   or of a scheduled task, never an administrator's. Its last line is PART-RESULT
#
# coord-run starts the first. By hand, in an empty short folder: set RUN_ISSUE=4938, RUN_PLATFORM=windows, RUN_HEAD, RUN_REPO (a
# clean checkout of that head), RUN_KIT (that head's staged kit) and RUN_EVIDENCE (a folder for the logs), then start this file
# with pwsh 7. Run the junctions part first and retain its final receipt. For the SSH part, keep the real SSH_CONNECTION
# variable and set RUN_JUNCTION_RECEIPT to that trusted receipt file. Both parts use the verified coord-run kit.
# It needs git, Python, Node.js and Cargo, and fetches what they build with. Everything is built in a copy that goes away.
param([ValidateSet('ssh', 'junctions')][string]$Part = 'ssh', [string]$Python = 'python')
$stageRoot = Join-Path ([IO.Path]::GetTempPath()) 'coord-run'
. (Join-Path $env:RUN_REPO 'runs/common.ps1')
$CodexUrl = 'https://github.com/dreamference/codex.git'
$CodexPin = '064c6b8c737f5b41d171fdda80bd9ef10ad06eb3'  # the submodule's commit at this head
$KnownRed = 'node_update::tests::the_nodes_own_ragon_is_refused_through_a_link_and_the_client_is_not'
$Bad = [Collections.Generic.List[string]]::new()

# What each log has to show as passed. A test that is gone, renamed, ignored or skipped is no pass.
$Crates = [ordered]@{
    'supervisor' = @(
        # #3696 names seven as red under this very token: these six, and the firewall's, which has a check of its own below.
        'a_killed_stand_in_is_restarted_with_backoff', 'a_kill_after_a_failed_launch_adds_one_restart',
        'a_started_server_comes_back_after_a_kill_and_answers', 'what_the_engine_prints_is_kept_as_sizes_while_telemetry_is_on',
        'a_stderr_that_refuses_writes_does_not_end_the_loop',
        'a_described_sidecar_runs_on_the_set_port_is_restarted_after_a_kill_and_obeys_requests',
        # #3778, and whether a process runs.
        'a_drill_whose_chosen_port_is_taken_before_start_moves_to_a_new_port_and_cleans_up',
        'a_process_that_may_not_be_opened_is_alive', 'an_ended_process_that_its_parent_still_holds_is_not_running',
        # #2973: the node's own folders stay under ProgramData.
        'the_nodes_folders_go_by_programdata_on_windows_and_by_the_one_home_elsewhere')
    'skills' = @(
        # #2734 and #2733.
        'start_writes_and_links_from_ragon', 'switching_the_ragon_source_off_removes_its_links_at_the_next_start',
        'a_state_from_before_the_desk_skills_gets_them_without_touching_the_users_own',
        'a_link_this_session_may_not_follow_is_named', 'a_bundle_that_escapes_links_out_or_is_too_large_is_refused',
        'bundle_installs_a_file_link_when_symlink_privilege_is_missing',
        'zip_installs_a_link_chain_when_symlink_privilege_is_missing',
        'zip_refuses_entries_below_a_link_awaiting_a_copy', 'a_tilde_is_the_one_home_folder')
    'names' = @('the_state_is_in_the_one_home_folder')
    'node-monitor' = @('the_store_is_in_the_one_home_folder')
    'airgapped' = @()
    'node-locator' = @()
}
$Advise = @('from_process_reads_each_variable_and_ignores_empty_or_unparsable_ones')
$Launcher = @('an_app_that_could_not_be_looked_for_counts_as_running', 'the_installed_ragon_is_named_without_the_verbatim_prefix',
    'a_name_that_leads_to_another_file_keeps_the_verbatim_prefix',
    'a_ragon_in_a_folder_only_a_verbatim_path_can_name_is_still_reached', 'the_script_finds_the_installed_ragon_first_on_its_path')

# Runs one check and goes on: one run names everything that is wrong.
function Step([string]$Name, [scriptblock]$Check) {
    Write-Host "== $Name ($([DateTime]::UtcNow.ToString('HH:mm:ss'))Z)"
    try { & $Check } catch { $Bad.Add("${Name}: $_"); Write-Host "NOT as expected: ${Name}: $_" }
}

# The Windows error with which `$Action` ended, 0 when it did not fail.
function Get-Refusal([scriptblock]$Action) {
    try { [void](& $Action); return 0 } catch {
        $why = $_.Exception
        while ($why.InnerException) { $why = $why.InnerException }
        return $why.HResult -band 0xFFFF
    }
}

# The account and the session are what is tested: rights that they do not have must be refused here first.
function Assert-Session([bool]$FollowsJunctions) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    try {
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'this session is an administrator''s' }
    } finally { $identity.Dispose() }
    $folder = (New-Item -ItemType Directory -Path (Join-Path $fixture 'session/real')).FullName
    $file = Join-Path $folder 'file'
    [IO.File]::WriteAllText($file, 'x')
    $link = Join-Path $fixture 'session/link'
    $refused = Get-Refusal { [IO.File]::CreateSymbolicLink($link, $file) }
    if ($refused -ne 1314) { throw "this session may make symbolic links, or was refused for another reason (error $refused, not 1314)" }
    $junction = Join-Path $fixture 'session/junction'
    [void](New-Item -ItemType Junction -Path $junction -Target $folder)
    $refused = Get-Refusal { [IO.File]::ReadAllText((Join-Path $junction 'file')) }
    if ($refused -ne $(if ($FollowsJunctions) { 0 } else { 448 })) {
        throw "this is the session of the other part: going through its own junction gave error $refused"
    }
    [IO.Directory]::Delete($junction)
    Write-Host "Session: ordinary account, no symbolic links, its own junctions $(if ($FollowsJunctions) { 'followed' } else { 'refused (448)' })"
}

# The kit, the source and the receipt are of one head. coord-run's copy of the source has no .git; it is checked byte by byte there.
function Get-KitRagon {
    $kit = Require-Kit
    if (Test-Path -LiteralPath (Join-Path $source '.git')) {
        $at = & git -C $source rev-parse HEAD
        if ($LASTEXITCODE -ne 0 -or $at -cne $env:RUN_HEAD) { throw "RUN_REPO is at $at, not at RUN_HEAD" }
        $changed = & git -C $source status --porcelain
        if ($LASTEXITCODE -ne 0 -or $changed) { throw 'RUN_REPO has changes of its own' }
    } elseif ($source -ine (Join-Path $stageRoot ("s/{0}/t" -f $env:RUN_HEAD.Substring(0,12)))) {
        throw 'RUN_REPO is neither a checkout nor coord-run''s copy'
    }
    $name = "windows-$env:RUN_HEAD"
    $expectedKit = Join-Path $HOME ".coord-run/kits/$name"
    if ($kit -ine $expectedKit -or [IO.File]::ReadAllText((Join-Path $kit '.coord-run')) -cne "coord-run $name") {
        throw 'verified staged kit required'
    }
    return (Get-Item -LiteralPath (Join-Path $kit 'bin/ragon.exe') -ErrorAction Stop).FullName
}

function Assert-Passed([string]$Log, [string[]]$Names) {
    $lines = @(Get-Content -LiteralPath (Join-Path $evidence $Log))
    if (!($lines -match '^test result: ok\. [1-9][0-9]* passed')) { throw "no test ran (see $Log)" }
    $missing = @($Names | Where-Object { !($lines -cmatch "^test (\w+::)*$_ \.\.\. ok$") })
    if ($missing) { throw "did not pass: $($missing -join ', ') (see $Log)" }
}

# `$Tests` are node ids. Every case passes; none is skipped.
function Invoke-Pytest([string]$Log, [int]$Cases, [string[]]$Tests) {
    Invoke-Logged $Log $venv (@('-m', 'pytest', '-q', '-rA', '-p', 'no:cacheprovider', '-o', 'faulthandler_timeout=120') + $Tests)
    $summary = @(Get-Content -LiteralPath (Join-Path $evidence $Log)) -match '^(=+ )?[0-9]+ passed'
    if ($summary.Count -ne 1 -or $summary[0] -notmatch "^(=+ )?$Cases passed(,? [0-9]+ warnings?)? in ") {
        throw "not $Cases passed and nothing else: $summary (see $Log)"
    }
}

function Install-Python {
    Invoke-Logged 'venv.log' $Python @('-m', 'venv', (Join-Path $fixture 'venv'))
    Invoke-Logged 'pip.log' $venv @('-m', 'pip', 'install', '-q', '-e', "${checkout}[dev,sdk]", 'pytest')
}

# The daemon tests of the kit's ragon.exe.
function Invoke-DaemonTests([string]$Log, [int]$Cases, [string[]]$Names) {
    $env:RAGON_REQUIRE_CONFORM = '1'
    $env:RAGON_CONFORM_RAGON = $ragon
    try { Invoke-Pytest $Log $Cases @($Names | ForEach-Object { "tests/test_daemon_update.py::$_" }) }
    finally { Remove-Item Env:RAGON_REQUIRE_CONFORM, Env:RAGON_CONFORM_RAGON }
}

$Receipt = if ($Part -eq 'ssh') { 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' }
    else { 'PART-RESULT issue={0} part=junctions result={1} platform={2} head={3}' }
Invoke-IssueRun '4938' $Receipt {
    # A folder of its own with a short name, for `$fixture` in all that follows: the exported workspace's paths would not fit
    # below the runner's folder, nor the daemon's socket, whose path has at most 107 bytes. It goes away at the end.
    $fixture = (New-Item -ItemType Directory -Path (Join-Path $env:USERPROFILE "r4938-$([guid]::NewGuid().ToString('N').Substring(0, 6))")).FullName
    try {
        $env:TEMP = $env:TMP = (New-Item -ItemType Directory -Path (Join-Path $fixture 't')).FullName
        if ($Part -eq 'ssh' -and [string]::IsNullOrWhiteSpace($env:SSH_CONNECTION)) { throw 'ordinary SSH session required' }
        Assert-Session ($Part -eq 'junctions')
        $ragon = Get-KitRagon
        $checkout = Copy-RunSource @('--exclude=.git', '.')
        $venv = Join-Path $fixture 'venv/Scripts/python.exe'
        Push-Location $checkout
        try {
            Install-Python
            if ($Part -eq 'junctions') {
                Step 'an update hands the daemon over' {
                    Invoke-DaemonTests 'daemon.log' 14 @('test_an_update_hands_a_stopped_daemon_over_to_the_installed_ragon',
                        'test_a_primary_that_refuses_runs_and_changes_nothing', 'test_with_the_switch_off_the_command_is_codexs_and_asks_nobody',
                        'test_an_idle_daemon_is_restarted_from_the_installed_ragon')
                }
                Step 'the code index records its toolchains' {
                    Invoke-Pytest 'toolchains.log' 2 @('tests/test_code_index.py::test_toolchains_are_recorded_without_the_symlink_privilege',
                        'tests/test_code_index.py::test_a_toolchain_that_cannot_be_opened_is_not_said_to_be_recorded')
                }
            } else {
                Step 'an update where no daemon starts and no package folder is linked' {
                    Invoke-DaemonTests 'daemon.log' 3 @('test_an_update_hands_a_stopped_daemon_over_to_the_installed_ragon[None]',
                        'test_with_the_switch_off_the_command_is_codexs_and_asks_nobody')
                }
                # #1380, #4060
                Step 'release downloads and the code index are put in place' {
                    Invoke-Pytest 'placement.log' 17 @('tests/test_release_asset_downloader.py', 'tests/test_one_home_on_windows.py',
                        'tests/test_code_index.py::test_the_npm_indexers_install_without_the_symlink_privilege')
                }

                # #2973
                Step 'the desktop''s night view' {
                    Push-Location 'desktop/electron'
                    try {
                        Install-Js 'desktop-deps.log'
                        $selection = 'not from another one a shell named'
                        Invoke-Logged 'desktop.log' npm.cmd @('test', '--', 'src/night.test.ts', '-t', $selection, '--reporter=json',
                            "--outputFile=$(Join-Path $evidence 'desktop.json')")
                        Assert-TestCount 'desktop.json' 1 -Selection $selection
                    } finally { Pop-Location }
                }

                $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
                $env:CARGO_INCREMENTAL = '0'
                $env:CARGO_PROFILE_RELEASE_DEBUG = 'none'
                $export = Join-Path $fixture 'x'
                Step 'the launcher and its crates in the exported workspace' {
                    $codex = Join-Path $checkout 'codex'
                    [void](New-Item -ItemType Directory -Force -Path $codex)
                    Invoke-Logged 'codex-init.log' git @('init', '-q', $codex)
                    Invoke-Logged 'codex-fetch.log' git @('-C', $codex, 'fetch', '-q', '--depth', '1', $CodexUrl, $CodexPin)
                    Invoke-Logged 'codex-checkout.log' git @('-C', $codex, '-c', 'core.autocrlf=false', '-c', 'core.longpaths=true', 'checkout', '-q', '--detach', $CodexPin)
                    $program = Join-Path $fixture 'export.py'
                    @'
import json, os, sys
sys.path.insert(0, os.getcwd())
from dreamference.runner.codex_branded_builder import CodexBrandedBuilder as Builder
from dreamference.runner.codex_test_runner import CodexTestRunner
export, answer = sys.argv[1:]
if not (Builder.prepare_source(export) and CodexTestRunner.apply_test_overlay(export)):
    sys.exit("could not export the pinned workspace")
v8 = Builder.fetch_rusty_v8(export)
if not v8:
    sys.exit("could not prepare the workspace's V8 inputs")
with open(answer, "w", encoding="utf-8") as out:
    json.dump({name: str(value) for name, value in v8.items()}, out)
'@ | Set-Content -Encoding utf8 -Path $program
                    $v8 = Join-Path $fixture 'v8.json'
                    Invoke-Logged 'export.log' $venv @($program, $export, $v8)
                    foreach ($entry in (Get-Content -LiteralPath $v8 -Raw | ConvertFrom-Json).PSObject.Properties) {
                        Set-Item "Env:$($entry.Name)" $entry.Value
                    }
                }
                if (Test-Path -LiteralPath (Join-Path $fixture 'v8.json')) {
                    Push-Location (Join-Path $export 'codex-rs')
                    try {
                        $test = @('test', '--release', '--no-fail-fast')
                        # #2973
                        Step 'advise' {
                            Invoke-Logged 'advise.log' cargo.exe ($test + @('-p', 'ragon-advise', '--lib', '--test', 'env_ask'))
                            Assert-Passed 'advise.log' $Advise
                        }
                        Step 'browser' {
                            Invoke-Logged 'browser.log' cargo.exe ($test + @('-p', 'ragon-browser', '--lib'))
                            Assert-Passed 'browser.log' @('a_browser_command_says_there_is_no_browser_use_instead_of_printing_usage')
                        }
                        Step 'launcher' {
                            Invoke-Logged 'launcher.log' cargo.exe ($test + @('-p', 'ragon-launcher', '--lib', '--', '--skip', $KnownRed))
                            Assert-Passed 'launcher.log' $Launcher
                        }
                        Step 'sign-in' {
                            Invoke-Logged 'sign-in.log' cargo.exe ($test + @('-p', 'ragon-launcher', '--test', 'auth_provider'))
                            Assert-Passed 'sign-in.log' @('the_sign_in_asks_the_primary_of_the_one_home_folder')
                        }
                    } finally { Pop-Location }
                }

                # These crates are built alone, which the launcher's manifest above them does not allow; this one is the copy's.
                Remove-Item -LiteralPath (Join-Path $checkout 'ragon-rs/Cargo.toml')
                foreach ($crate in $Crates.Keys) {
                    Step $crate {
                        Invoke-Logged "$crate.log" cargo.exe @('test', '--release', '--no-fail-fast', '--manifest-path', "ragon-rs/$crate/Cargo.toml")
                        Assert-Passed "$crate.log" $Crates[$crate]
                    }
                }
                # The seventh of #3696 passes in two ways, and says which.
                Step 'firewall' {
                    Invoke-Logged 'firewall.log' cargo.exe @('test', '--release', '--manifest-path', 'ragon-rs/supervisor/Cargo.toml', '--lib', '--',
                        '--exact', 'firewall::tests::removing_rules_that_are_not_there_succeeds', '--nocapture')
                    $said = Get-Content -LiteralPath (Join-Path $evidence 'firewall.log') -Raw
                    if ($said -notmatch 'test result: ok\. 1 passed') { throw 'it did not run (see firewall.log)' }
                    if ($said -match 'not checked: this session may not read the firewall''s rules') {
                        Write-Host 'SKIPPED: the removal of firewall rules. This session may not read them, and the program says so.'
                    } else { Write-Host 'Shown: rules that are not there are removed without an error.' }
                }
            }
        } finally { Pop-Location }
    } finally { Remove-Item -LiteralPath $fixture -Recurse -Force }

    Write-Host 'Not shown here, each needs a run of its own:'
    if ($Part -eq 'ssh') {
        Write-Host '  The other daemon cases and recorded toolchains are checked in the separate junctions run'
        Write-Host '  #2734: skills behind a link. This session may not follow it, and ragon says so (shown above)'
        Write-Host "  #1382: $KnownRed is left out, red in this session for a reason of its own"
    }
    Write-Host '  #1357: release-candidate runningVersion display stays open on #4938'
    Write-Host '  #3791: web sessions run under the service''s account. It stays open; this package does not change it'
    Write-Host '  #3998: the repeated install (supervisor, --ignored, elevated)'
    Write-Host '  #4353: scripts/ci/primary_watchdog_windows.ps1 (elevated)'
    Write-Host '  #1420: the first hook''s time; #1178: the version route of an installed service and the desktop''s notice'
    if ($Part -eq 'ssh') {
        $expected = "PART-RESULT issue=4938 part=junctions result=PASS platform=windows head=$env:RUN_HEAD"
        if (!$env:RUN_JUNCTION_RECEIPT -or (Get-Content -LiteralPath $env:RUN_JUNCTION_RECEIPT -Tail 1) -cne $expected) {
            throw 'same-head junction receipt required'
        }
    }
    if ($Bad.Count) { throw "$($Bad.Count) of the checks: $($Bad -join '; ')" }
}
