"""`ragon-admin web public name ...` (PW-17 to PW-19): the wiring of the `ragon-name` binary.

The air-gap level is resolved first and anything but an explicit `off` refuses before the binary is
located or run; the binary is only ever handed `--airgapped off`.
"""

import subprocess

import pytest

from dreamference.cli import dreamference_cli_controller as controller
from dreamference.cli.web_public_name_command import (
    REFUSAL,
    WebPublicNameCommand,
)


@pytest.fixture
def ran(monkeypatch):
    calls: list[list[str]] = []

    def fake_run(argv, **kwargs):
        calls.append(argv)
        return subprocess.CompletedProcess(argv, 0)

    monkeypatch.setattr(WebPublicNameCommand, "executable", lambda: "/bin/ragon-name")
    monkeypatch.setattr(subprocess, "run", fake_run)
    return calls


def admin(argv):
    with pytest.raises(SystemExit) as exit_info:
        controller.main(argv)
    return exit_info.value.code


@pytest.mark.parametrize("level", ["on", "weird", None, ""])
def test_air_gap_on_refuses_before_the_binary_runs(monkeypatch, ran, capsys, level):
    from dreamference.config.dreamference_config import DreamferenceConfig

    monkeypatch.setattr(DreamferenceConfig, "resolve_airgapped_level", lambda *a, **k: level)
    code = admin(["web", "public", "name", "claim", "alice", "--address", "198.51.100.7"])
    assert code == 1
    assert REFUSAL in capsys.readouterr().err
    assert ran == []


def test_web_port_still_parses_and_takes_no_extra_words():
    parser = controller.DreamferenceCLIController.build_parser()
    args = parser.parse_args(["web", "--port", "9001"])
    assert args.port == 9001 and args.public_words == []
    args = parser.parse_args(["web"])
    assert args.port == 8501 and args.public_words == []


def test_a_resolver_failure_counts_as_on(monkeypatch, ran, capsys):
    from dreamference.config.dreamference_config import DreamferenceConfig

    def boom(*args, **kwargs):
        raise RuntimeError("unreadable")

    monkeypatch.setattr(DreamferenceConfig, "resolve_airgapped_level", boom)
    assert admin(["web", "public", "name", "release"]) == 1
    assert ran == []


def test_off_runs_the_binary_with_the_level_and_the_words(monkeypatch, ran):
    monkeypatch.setattr(WebPublicNameCommand, "airgapped_off", lambda: True)
    code = admin(
        [
            "web",
            "public",
            "name",
            "claim",
            "alice",
            "--address",
            "198.51.100.7",
            "--service",
            "https://n.example",
        ]
    )
    assert code == 0
    assert ran == [
        [
            "/bin/ragon-name",
            "--airgapped",
            "off",
            "claim",
            "alice",
            "--address",
            "198.51.100.7",
            "--service",
            "https://n.example",
        ]
    ]


def test_an_unbuilt_binary_is_said_not_guessed(monkeypatch, capsys):
    monkeypatch.setattr(WebPublicNameCommand, "airgapped_off", lambda: True)
    monkeypatch.setattr(WebPublicNameCommand, "executable", lambda: None)
    assert admin(["web", "public", "name", "release"]) == 1
    assert "not installed" in capsys.readouterr().err


def test_an_unknown_verb_or_group_is_usage(monkeypatch, ran, capsys):
    monkeypatch.setattr(WebPublicNameCommand, "airgapped_off", lambda: True)
    assert admin(["web", "public", "name", "frobnicate"]) == 2
    assert admin(["web", "public", "other"]) == 2
    assert ran == []
