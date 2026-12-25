"""`ragon-admin monitor fleet show|check`: the additions file's refusals, on the fixtures the Rust reader shares."""

import pathlib
import re

import pytest

from dreamference.cli import monitor_command
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.cli.fleet_config import FleetConfig
from dreamference.cli.monitor_command import MonitorCommand

FIXTURES = pathlib.Path(__file__).parent.parent / "ragon-rs/node-monitor/tests/fixtures/fleet"
NODES = ["node-a", "node-b", "node-c"]
CLIENTS = ["desk-1"]


def _files(kind):
    return sorted((FIXTURES / kind).glob("*.toml"), key=lambda p: p.name)


@pytest.mark.parametrize("path", _files("good"), ids=lambda p: p.name)
def test_good_fixtures_pass(path):
    parsed, errors = FleetConfig.check_text(path.read_text(encoding="utf-8"), NODES, CLIENTS)
    assert errors == [] and parsed is not None


@pytest.mark.parametrize("path", _files("bad"), ids=lambda p: p.name)
def test_bad_fixtures_are_refused_with_the_line(path):
    text = path.read_text(encoding="utf-8")
    want = int(re.match(r"# expect: line (\d+)", text).group(1))
    parsed, errors = FleetConfig.check_text(text, NODES, CLIENTS)
    assert parsed is None and errors[0][0] == want, errors


def test_full_file_reads_into_records():
    parsed, _ = FleetConfig.check_text(
        (FIXTURES / "good/full.toml").read_text(encoding="utf-8"), NODES, CLIENTS
    )
    assert parsed["backup"][0]["every"] == "1h" and parsed["mount"][0]["min_free"] == "50G"
    assert parsed["component"]["node-b/power"]["class"] == "critical"


def test_the_switch_is_off_unless_set():
    assert not FleetConfig.enabled("")
    assert not FleetConfig.enabled("[monitor.fleet]\nenabled = false\n")
    assert not FleetConfig.enabled("[monitor.node]\nenabled = true\n")
    assert FleetConfig.enabled("[monitor.fleet]\nenabled = true # on\n")


@pytest.fixture
def home(tmp_path, monkeypatch):
    monkeypatch.setattr(pathlib.Path, "home", classmethod(lambda cls: tmp_path))
    monkeypatch.setattr(MonitorCommand, "paired_nodes", classmethod(lambda cls: NODES))
    folder = tmp_path / ".config/dreamference"
    (folder / "monitor").mkdir(parents=True)
    return folder


def _run(*argv):
    return MonitorCommand.run(
        DreamferenceCLIController.build_parser().parse_args(["monitor", *argv])
    )


def test_off_by_default(home, capsys):
    assert _run("fleet", "check") == 2
    assert "off" in capsys.readouterr().out


def test_check_names_the_line_and_keeps_the_last_good_copy(home, capsys):
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    target = home / "monitor/fleet.toml"
    target.write_text('[defaults]\ndaily_hour = "09:30"\n', encoding="utf-8")
    good = home / "monitor/fleet.last-good.toml"
    good.write_text(target.read_text(encoding="utf-8"), encoding="utf-8")
    assert _run("fleet", "check") == 0
    target.write_text('[defaults]\ndaily_hour = "09:30"\ncolour = 1\n', encoding="utf-8")
    assert _run("fleet", "check") == 1
    assert "fleet.toml:3:" in capsys.readouterr().err
    assert _run("fleet", "show") == 1
    assert "09:30" in capsys.readouterr().out


def test_no_file_means_defaults(home, capsys):
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    assert _run("fleet", "show") == 0
    assert "defaults" in capsys.readouterr().out


def test_a_value_with_shell_characters_never_reaches_a_command(home, monkeypatch, capsys):
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    (home / "monitor/fleet.toml").write_text(
        (FIXTURES / "good/shell_chars.toml").read_text(encoding="utf-8"), encoding="utf-8"
    )

    def forbidden(*args, **kwargs):
        raise AssertionError("a command was run")

    for name in ("run", "Popen", "call", "check_output"):
        monkeypatch.setattr(monitor_command.subprocess, name, forbidden)
    monkeypatch.setattr(monitor_command.os, "system", forbidden)
    assert _run("fleet", "show") == 0
    assert "rm -rf" in capsys.readouterr().out


@pytest.mark.parametrize(
    "line",
    ['every = "05m"', 'every = "99999999999999d"', "path = '/x'", 'every = "٣h"', "every = 5"],
)
def test_forms_the_rust_reader_refuses_are_refused_here(line):
    parsed, errors = FleetConfig.check_text(
        f'[[backup]]\nnode = "node-a"\npath = "/x"\n{line}\n', NODES
    )
    assert parsed is None or line.startswith("path")
    if parsed is None:
        assert errors[0][0] == 4


def test_a_lone_carriage_return_is_not_a_line_break():
    _, errors = FleetConfig.check_text('[defaults]\rcolour = "x"\n')
    assert errors[0][0] == 1


def test_the_switch_reads_only_the_table_form():
    assert not FleetConfig.enabled("[monitor]\nfleet = {enabled = true}\n")
    assert not FleetConfig.enabled("monitor = 1\n")


def test_a_good_file_is_kept_as_the_last_good_copy(home, capsys):
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    (home / "monitor/fleet.toml").write_bytes(b"\xff\xfe")
    assert _run("fleet", "check") == 1
    assert "fleet.toml:1:" in capsys.readouterr().err
    (home / "monitor/fleet.toml").write_text('[defaults]\ndaily_hour = "07:15"\n', encoding="utf-8")
    assert _run("fleet", "check") == 0
    assert "07:15" in (home / "monitor/fleet.last-good.toml").read_text(encoding="utf-8")


@pytest.mark.parametrize(
    "text, line",
    [
        ('[[mount]]\nnode = "node-a"\npath = "/a\x01b"\n', 3),
        ('[[backup]]\nnode = "ghost"\npath = "rel"\n', 3),
        ('[client."d\\qesk"]\nalways_on = true\n', 1),
    ],
)
def test_review_cases_refuse_at_the_line_the_rust_reader_does(text, line):
    parsed, errors = FleetConfig.check_text(text, NODES)
    assert parsed is None and errors[0][0] == line, errors


def test_check_uses_the_given_file_and_names(home, capsys):
    """Each flag has its own line in the answer, so none of the three can be dropped."""
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    target = home / "monitor/wrong.toml"
    # `node-c` is paired here, but it is not one of the names given with --nodes.
    target.write_text(
        '[client."desk-1"]\nalways_on = true\n'
        '[client."desk-9"]\nalways_on = true\n'
        '[node."node-x"]\nmay_be_off = true\n'
        '[node."node-c"]\nmay_be_off = true\n',
        encoding="utf-8",
    )
    names = ["--nodes", "node-a,node-x", "--clients", "desk-1"]
    assert _run("fleet", "check", "--file", str(target), *names) == 1
    err = capsys.readouterr().err
    assert "wrong.toml:3:" in err and "desk-9" in err
    assert "wrong.toml:7:" in err and "node-c" in err
    assert "desk-1" not in err and "node-x" not in err


def test_show_uses_the_given_file_and_names(home, capsys):
    (home / "config.toml").write_text("[monitor.fleet]\nenabled = true\n", encoding="utf-8")
    target = home / "monitor/other.toml"
    target.write_text(
        '[client."desk-1"]\nalways_on = true\n[node."node-x"]\nmay_be_off = true\n',
        encoding="utf-8",
    )
    names = ["--nodes", "node-x", "--clients", "desk-1"]
    assert _run("fleet", "show", "--file", str(target), *names) == 0
    shown = capsys.readouterr().out
    assert "desk-1" in shown and "node-x" in shown
