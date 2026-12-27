"""`ragon-admin searxng {start,status}`: its exit codes, and the node told only of a running SearXNG."""

import re
import sys
from pathlib import Path

import pytest

from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.chat.searxng_status import SearxngStatus
from dreamference.cli.searxng_command import SEARXNG_URL, SearxngCommand
from dreamference.node.node_advertiser import NodeAdvertiser


@pytest.mark.parametrize(("started", "code", "told"), [(False, 1, []), (True, 0, ["told"])])
def test_start_tells_the_node_only_once_searxng_runs(monkeypatch, started, code, told):
    told_clients = []
    monkeypatch.setattr(SearxngSidecar, "start", classmethod(lambda cls, say=None: started))
    monkeypatch.setattr(
        NodeAdvertiser, "on_searxng_started", classmethod(lambda cls: told_clients.append("told"))
    )
    assert SearxngCommand.run("start") == code
    assert told_clients == told


@pytest.mark.parametrize("code", [0, 1, 2])
def test_status_exits_with_the_state_of_the_engines(monkeypatch, capsys, code):
    asked = []

    def report(cls, container, base_url):
        asked.append(base_url)
        return [f"engine state {code}"], code

    monkeypatch.setattr(SearxngStatus, "report_lines", classmethod(report))
    # The container report is the Linux one; macOS reads the launchd daemon (test_mac_sidecars.py).
    monkeypatch.setattr(sys, "platform", "linux")
    assert SearxngCommand.run("status") == code
    assert asked == [SEARXNG_URL]
    assert f"engine state {code}" in capsys.readouterr().out


@pytest.mark.parametrize("subcommand", [None, "stop"])
def test_anything_else_prints_the_usage_and_starts_nothing(monkeypatch, subcommand):
    monkeypatch.setattr(
        SearxngSidecar, "start", classmethod(lambda cls, say=None: pytest.fail("nothing starts"))
    )
    assert SearxngCommand.run(subcommand) == 2


def test_each_docker_smoke_control_finds_its_one_mutation_target():
    """The controls change a copy of the sources; a target that moved leaves a control with nothing to break."""
    root = Path(__file__).resolve().parents[1]
    script = (root / "tests/integration/searxng-docker-controls.sh").read_text(encoding="utf-8")
    files = dict(re.findall(r"^(\w+)=(dreamference/\S+\.py)$", script, re.MULTILINE))
    controls = re.findall(
        r"""^replace_once "\$scratch/\$(\w+)" (\$?)'([^']*)' """, script, re.MULTILINE
    )
    assert len(controls) == len(re.findall(r'^replace_once "', script, re.MULTILINE)) > 0
    for name, ansi, target in controls:
        text = (root / files[name]).read_text(encoding="utf-8")
        before = target.replace("\\n", "\n") if ansi else target
        assert text.count(before) == 1, f"{files[name]}: {before!r}"
