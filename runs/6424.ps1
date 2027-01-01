# est_minutes=30 needs=none platform=windows scope=platform-specific kit=none tools=git,cargo.exe,tar.exe,python3
# Tracker #6424: what cmd.exe writes to a pipe in an ANSI, an OEM, the UTF-8 or the UTF-16 page reaches the
# model, the live output and the receipt as the same text, also when the exec server runs the command.
# Needs a Windows with a Western region.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6424' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $items = @(Get-ChildItem -LiteralPath $source -Force -Name |
        Where-Object { $_ -notin @('.git', 'codex', 'ragon-engine') })
    $checkout = Copy-RunSource $items
    $prepare = Join-Path $fixture 'prepare.py'
    $program = @'
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import CODEX_RELEASE_TAG, CodexBrandedBuilder

checkout, fixture = map(Path, sys.argv[1:])
codex = checkout / "codex"
url = subprocess.check_output(
    ["git", "config", "-f", str(checkout / ".gitmodules"), "submodule.codex.url"], text=True
).strip()
subprocess.run(["git", "init", "-q", str(codex)], check=True)
subprocess.run(
    ["git", "-C", str(codex), "fetch", "-q", "--depth", "1", url, f"refs/tags/{CODEX_RELEASE_TAG}"],
    check=True,
)
subprocess.run(["git", "-C", str(codex), "checkout", "-q", "--detach", "FETCH_HEAD"], check=True)
export = fixture / "src"
if not CodexBrandedBuilder.prepare_source(str(export)):
    sys.exit("Could not prepare the launcher workspace")
tests = checkout / "codex-tests" / "patches" / "0104-tests-windows-pipe-text.patch"
CodexBrandedBuilder.git_apply(str(export), str(tests)).check_returncode()
'@
    [IO.File]::WriteAllText($prepare, $program)
    $oldPythonPath = $env:PYTHONPATH
    $oldHome = $env:HOME
    $env:PYTHONPATH = $checkout
    $env:HOME = $fixture
    Push-Location -LiteralPath $checkout
    try {
        Invoke-Logged 'prepare.log' 'python3' @($prepare, $checkout, $fixture)
    } finally {
        Pop-Location
        $env:PYTHONPATH = $oldPythonPath
        $env:HOME = $oldHome
    }
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '6' }
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    Push-Location -LiteralPath (Join-Path $fixture 'src/codex-rs')
    try {
        Invoke-Logged 'pipe.log' cargo.exe @('test', '-p', 'codex-core', '--test', 'all', 'windows_pipe_text')
        Invoke-Logged 'decoder.log' cargo.exe @('test', '-p', 'codex-core', '--lib', 'pipe_text')
        Invoke-Logged 'server.log' cargo.exe @('test', '-p', 'codex-exec-server', '--test', 'windows_pipe_text')
    } finally {
        Pop-Location
    }
    Assert-CargoPass 'pipe.log' 'suite::windows_pipe_text::cmd_pipe_output_is_text_in_every_code_page'
    Assert-CargoPass 'server.log' 'cmd_pipe_output_is_text_through_the_exec_server'
    foreach ($case in 'utf8_is_passed_on_at_once_and_never_changed', 'utf16_is_read_across_any_split',
        'a_quiet_command_is_not_kept_waiting', 'the_likelier_page_has_less_doubt',
        'the_two_pages_it_is_given_are_told_apart', 'a_system_set_to_utf8_reads_the_pages_of_its_region',
        'the_two_streams_stay_in_order') {
        if ((Get-Content -LiteralPath (Join-Path $evidence 'decoder.log')) -notcontains "test unified_exec::pipe_text::tests::$case ... ok") {
            throw "The decoder test $case did not pass"
        }
    }
}
