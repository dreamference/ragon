# est_minutes=30 needs=none platform=windows scope=platform-specific kit=none tools=git,cargo.exe,tar.exe,python3.11
# Tracker #6424: what cmd.exe writes to a pipe in an ANSI, an OEM, the UTF-8 or the UTF-16 page reaches the
# model, the live output and the receipt as the same text, also when the exec server runs the command.
# Needs a Windows with a Western region.
. (Join-Path $env:RUN_REPO 'runs/common.ps1')

Invoke-IssueRun '6424' 'RUN-RESULT issue={0} result={1} platform={2} head={3} needs=none' {
    $page = (Get-ItemProperty -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Control\Nls\CodePage').ACP
    if ($page -notin '1252', '65001') { throw "This proof needs a Western region, not code page $page" }
    $items = @(Get-ChildItem -LiteralPath $source -Force -Name |
        Where-Object { $_ -notin @('.git', 'codex', 'ragon-engine') })
    $checkout = Copy-RunSource $items
    $prepare = Join-Path $fixture 'prepare.py'
    $program = @'
import json
import subprocess
import sys
from pathlib import Path

from dreamference.runner.codex_branded_builder import (
    CODEX_LOCKFILE_COMMIT,
    CODEX_RELEASE_TAG,
    CodexBrandedBuilder,
)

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
head = subprocess.check_output(["git", "-C", str(codex), "rev-parse", "HEAD"], text=True).strip()
if head != CODEX_LOCKFILE_COMMIT:
    sys.exit(f"{CODEX_RELEASE_TAG} is {head}, not the pinned {CODEX_LOCKFILE_COMMIT}")
export = fixture / "src"
if not CodexBrandedBuilder.prepare_source(str(export)):
    sys.exit("Could not prepare the launcher workspace")
tests = checkout / "codex-tests" / "patches" / "0104-tests-windows-pipe-text.patch"
CodexBrandedBuilder.git_apply(str(export), str(tests)).check_returncode()
v8 = CodexBrandedBuilder.fetch_rusty_v8(str(export))
if not v8:
    sys.exit("Could not fetch the checked V8 build")
(fixture / "v8.json").write_text(json.dumps(v8), encoding="utf-8")
'@
    [IO.File]::WriteAllText($prepare, $program)
    $oldPythonPath = $env:PYTHONPATH
    $oldHome = $env:HOME
    $env:PYTHONPATH = $checkout
    $env:HOME = $fixture
    Push-Location -LiteralPath $checkout
    try {
        $python = if ($env:RUN_PYTHON) { $env:RUN_PYTHON } else { 'python3' }
        $oldPythonIoEncoding = $env:PYTHONIOENCODING
        $env:PYTHONIOENCODING = 'utf-8'
        Invoke-Logged 'prepare.log' $python @($prepare, $checkout, $fixture)
    } finally {
        $env:PYTHONIOENCODING = $oldPythonIoEncoding
        Pop-Location
        $env:PYTHONPATH = $oldPythonPath
        $env:HOME = $oldHome
    }
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '6' }
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $env:CARGO_TARGET_DIR = Join-Path $fixture 'target'
    # The agent's test harness needs more than the 2 MiB that a test thread has.
    $env:RUST_MIN_STACK = '16777216'
    foreach ($entry in (Get-Content -Raw -LiteralPath (Join-Path $fixture 'v8.json') | ConvertFrom-Json).PSObject.Properties) {
        [Environment]::SetEnvironmentVariable($entry.Name, [string]$entry.Value, 'Process')
    }
    Push-Location -LiteralPath (Join-Path $fixture 'src/codex-rs')
    try {
        Invoke-Logged 'decoder.log' cargo.exe @('test', '-p', 'codex-core', '--lib', 'pipe_text')
        Invoke-Logged 'pipe.log' cargo.exe @('test', '-p', 'codex-core', '--test', 'all', 'windows_pipe_text')
        Invoke-Logged 'server.log' cargo.exe @('test', '-p', 'codex-exec-server', '--test', 'windows_pipe_text')
    } finally {
        Pop-Location
    }
    Assert-CargoPass 'pipe.log' 'suite::windows_pipe_text::cmd_pipe_output_is_text_in_every_code_page'
    Assert-CargoPass 'server.log' 'cmd_pipe_output_is_text_through_the_exec_server'
    foreach ($case in 'utf8_is_passed_on_at_once_and_never_changed', 'utf16_is_read_across_any_split',
        'a_line_feed_byte_inside_a_character_ends_no_line', 'plain_lines_beside_utf16_are_not_drawn_into_it',
        'the_first_utf16_line_waits_across_every_byte_split',
        'a_child_selected_oem_page_outside_the_two_candidates_is_unknown',
        'each_stream_keeps_its_order_in_any_schedule', 'a_quiet_command_is_not_kept_waiting', 'the_likelier_page_has_less_doubt',
        'the_two_pages_it_is_given_are_told_apart', 'a_system_set_to_utf8_reads_the_pages_of_its_region',
        'the_two_streams_stay_in_order') {
        if ((Get-Content -LiteralPath (Join-Path $evidence 'decoder.log')) -notcontains "test unified_exec::pipe_text::tests::$case ... ok") {
            throw "The decoder test $case did not pass"
        }
    }
}
