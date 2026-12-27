"""The script behind `ragon server setup` on Windows (trackers #4441 and #4443), run in PowerShell.

Windows' own firewall and task commands are stood in for by functions of the same names; the network
category itself needs Windows (`tests/windows/`).
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "ragon-rs/supervisor/src/host_setup_windows.ps1"
PWSH = os.environ.get("RAGON_TEST_PWSH") or shutil.which("pwsh")
PROGRAM = r"C:\Program Files\Ragon\current\engine\ragon-serve.exe"
RAGON = r"C:\Program Files\Ragon\current\bin\ragon.exe"
WORDS = f"TCP 8000 for {PROGRAM} on Ethernet (Private)"

FAKES = f"""
$script:Rules = @([pscustomobject]@{{ Name = 'Mine'; Direction = 'Inbound'; Action = 'Allow'; Enabled = 'True'
    EdgeTraversalPolicy = 'Block'; Description = 'Ragon network setup'; Profile = 'Private' }},
    [pscustomobject]@{{ Name = 'Other'; Direction = 'Inbound' }})
$script:Remote = 'LocalSubnet'
$script:Tasks = @()
function Get-NetFirewallRule($PolicyStore) {{ $script:Rules }}
filter Get-NetFirewallPortFilter {{ [pscustomobject]@{{ Protocol = 'TCP'; LocalPort = '8000'; RemotePort = 'Any' }} }}
filter Get-NetFirewallApplicationFilter {{ [pscustomobject]@{{ Program = '{PROGRAM}'; Package = $null }} }}
filter Get-NetFirewallAddressFilter {{ [pscustomobject]@{{ LocalAddress = 'Any'; RemoteAddress = $script:Remote }} }}
filter Get-NetFirewallInterfaceFilter {{ [pscustomobject]@{{ InterfaceAlias = 'Ethernet' }} }}
filter Get-NetFirewallServiceFilter {{ [pscustomobject]@{{ Service = 'Any' }} }}
filter Remove-NetFirewallRule {{ $name = $_.Name; $script:Rules = @($script:Rules | Where-Object Name -ne $name) }}
function Get-ScheduledTask {{
    [pscustomobject]@{{ TaskPath = '\\Other\\'; TaskName = 'Ragon network setup' }}
    $script:Tasks
}}
function Register-ScheduledTask($TaskPath, $TaskName, $Xml) {{
    $exec = ([xml]$Xml).Task.Actions.Exec
    $script:Tasks += [pscustomobject]@{{ TaskPath = $TaskPath; TaskName = $TaskName; State = 'Ready'
        Actions = @([pscustomobject]@{{ Execute = $exec.Command; Arguments = $exec.Arguments }}) }}
}}
function Unregister-ScheduledTask($TaskPath, $TaskName, [switch]$Confirm) {{
    if ($Confirm) {{ throw 'it would ask' }}
    $script:Tasks = @($script:Tasks | Where-Object {{ $_.TaskPath -ne $TaskPath -or $_.TaskName -ne $TaskName }})
}}
"""
TASK = {
    "task": "Ragon network setup",
    "program": RAGON,
    "arguments": "server setup --network-connected",
}
XML = (
    '<Task><Actions Context="System"><Exec>'
    f"<Command>{RAGON}</Command><Arguments>server setup --network-connected</Arguments>"
    "</Exec></Actions></Task>"
)

pytestmark = pytest.mark.skipif(PWSH is None, reason="pwsh is not installed")


def ask(tmp_path: Path, *requests: dict[str, str], before: str = "") -> list[str]:
    """The answers to `requests`, one after the other on the same stand-in PC."""
    assert PWSH is not None
    lines = [FAKES, before]
    for request in requests:
        lines.append(f"$setupInput = '{json.dumps(request).encode().hex()}'")
        lines.append(f"try {{ . '{SCRIPT}' }} catch {{ 'error: ' + $_.Exception.Message }}")
    script = tmp_path / "run.ps1"
    script.write_text("\n".join(lines), encoding="utf-8")
    done = subprocess.run(
        [PWSH, "-NoProfile", "-File", str(script)],
        capture_output=True,
        text=True,
        timeout=120,
        env=dict(os.environ, HOME=str(tmp_path), DOTNET_SYSTEM_GLOBALIZATION_INVARIANT="1"),
    )
    assert done.returncode == 0, done.stdout + done.stderr
    said = done.stdout.splitlines()
    return [json.loads(line) if line.startswith('"') else line for line in said]


def test_a_rule_is_read_back_in_the_words_of_the_record(tmp_path: Path) -> None:
    rule = {"operation": "Rule", "ruleName": "Mine"}
    assert ask(tmp_path, rule, {**rule, "ruleName": "Gone"}) == [WORDS, "none"]


def test_a_rule_that_somebody_opened_further_is_no_longer_ragons(tmp_path: Path) -> None:
    (said,) = ask(
        tmp_path, {"operation": "Rule", "ruleName": "Mine"}, before="$script:Remote = 'Any'"
    )
    assert said == f"changed: {WORDS}"


def test_the_task_is_made_once_and_known_again(tmp_path: Path) -> None:
    on = {**TASK, "operation": "TaskOn", "xml": XML}
    look = {**TASK, "operation": "Task"}
    said = ask(tmp_path, look, on, look, on)
    assert said[:3] == ["off", "on", "on"]
    assert said[3] == "error: A scheduled task has the name already."


def test_a_task_that_runs_something_else_is_not_taken_for_ragons(tmp_path: Path) -> None:
    on = {**TASK, "operation": "TaskOn", "xml": XML.replace("ragon.exe", "other.exe")}
    look = {**TASK, "operation": "Task"}
    assert ask(tmp_path, on, look) == ["changed", "changed"]


def test_an_unknown_request_is_refused(tmp_path: Path) -> None:
    assert ask(tmp_path, {"operation": "Format"}) == ["error: Invalid Windows setup operation."]


def test_the_way_back_removes_only_the_rule_that_ragon_made(tmp_path: Path) -> None:
    look = {"operation": "Rule", "ruleName": "Mine"}
    remove = {"operation": "NoRule", "ruleName": "Mine", "words": WORDS}
    assert ask(tmp_path, {**remove, "words": WORDS.replace("8000", "9000")}, look) == [
        "error: The firewall rule is not as Ragon made it any more.",
        WORDS,
    ]
    assert ask(tmp_path, remove, look) == ["none", "none"]
    # The other rule of the PC is still there.
    assert ask(tmp_path, remove, before="$script:Rules[1].Name = 'Mine2'") == ["none"]


def test_the_way_back_removes_only_the_task_that_ragon_made(tmp_path: Path) -> None:
    on = {**TASK, "operation": "TaskOn", "xml": XML}
    off = {**TASK, "operation": "TaskOff"}
    look = {**TASK, "operation": "Task"}
    assert ask(tmp_path, on, off, look) == ["on", "off", "off"]
    other = {**on, "xml": XML.replace("ragon.exe", "other.exe")}
    refused = "error: The scheduled task is not as Ragon made it any more."
    assert ask(tmp_path, other, off, look) == ["changed", refused, "changed"]
