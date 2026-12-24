"""`ragon-admin web public name claim|update|release` with `[features] public_names` on and off (#566).

The stand-in `ragon-name` is a script that records its arguments; the real one is tested in
`ragon-rs/names/tests/tls.rs`.
"""

import stat
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import main
from dreamference.config.airgapped_resolver import AirgappedResolver
from dreamference.node.node_settings import NodeSettings

CLAIM = ("claim", "alice", "--address", "198.51.100.7", "--service", "https://names.example")
UPDATE = ("update", "--address", "198.51.100.8")
ON = "[features]\npublic_names = true\n"
OFF: list[str | bytes] = [
    "",
    "[features]\npublic_names = false\n",
    '[features]\npublic_names = "true"\n',
    "[features]\npublic_names = 1\n",
    "features = true\n",
    "[features\npublic_names = true\n",
    "[features]\npublic_names =\n",
    b"[features]\npublic_names = true\n\xff\n",
    b"\x80[features]\npublic_names = true\n",
    ON + "digits = " + "9" * 5000 + "\n",
    ON + "deep = " + "[" * 20000 + "\n",
]


class Node:
    """A scratch home with a stand-in `ragon-name` that exits with `status`."""

    def __init__(self, home: Path) -> None:
        self.home, self.log = home, home / "ran"
        self.binary = home / "bin/ragon-name"
        self.binary.parent.mkdir()
        self.install(0)

    def install(self, status: int) -> None:
        self.binary.write_text(f'#!/bin/sh\necho "$@" >> {self.log}\nexit {status}\n')
        self.binary.chmod(self.binary.stat().st_mode | stat.S_IXUSR)

    def switch(self, text: str | bytes) -> None:
        path = self.home / ".config/dreamference/config.toml"
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(text, bytes):
            path.write_bytes(text)
        else:
            path.write_text(text, encoding="utf-8")

    def ran(self) -> list[str]:
        return self.log.read_text().splitlines() if self.log.exists() else []


@pytest.fixture
def node(tmp_path, monkeypatch) -> Node:
    monkeypatch.setenv("HOME", str(tmp_path))
    # Computed at import: what the parser reads is the same file.
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH",
        tmp_path / ".config/dreamference/config.toml",
    )
    made = Node(tmp_path)
    ragon = str(tmp_path / "bin/ragon")
    monkeypatch.setattr(AirgappedResolver, "binary", classmethod(lambda cls: ragon))
    monkeypatch.setattr(AirgappedResolver, "level", classmethod(lambda cls: "off"))
    return made


def run(*args: str) -> int:
    with pytest.raises(SystemExit) as exit_info:
        main(["web", "public", "name", *args])
    return int(exit_info.value.code or 0)


@pytest.mark.parametrize("text", OFF)
@pytest.mark.parametrize("words", [CLAIM, UPDATE])
def test_with_the_switch_off_nothing_is_run(node, capsys, text, words) -> None:
    node.switch(text)
    assert run(*words) == 1
    assert "public_names = true" in capsys.readouterr().out
    assert not NodeSettings.public_names()
    assert node.ran() == []


def test_unreadable_config_directory_leaves_the_switch_off(node, capsys) -> None:
    (node.home / ".config/dreamference/config.toml").mkdir(parents=True)
    assert not NodeSettings.public_names()
    assert run(*CLAIM) == 1
    assert "public_names = true" in capsys.readouterr().out
    assert node.ran() == []


def test_a_name_can_be_released_with_the_switch_off(node) -> None:
    assert run("release") == 0
    state = node.home / ".config/dreamference/name"
    assert node.ran() == [f"--airgapped off --state {state} release"]


def test_with_the_switch_on_the_binary_gets_the_level_and_the_words(node) -> None:
    node.switch(ON)
    assert run(*CLAIM) == 0
    assert run(*UPDATE) == 0
    head = f"--airgapped off --state {node.home / '.config/dreamference/name'}"
    assert node.ran() == [
        f"{head} --service https://names.example claim alice --address 198.51.100.7",
        f"{head} update --address 198.51.100.8",
    ]


@pytest.mark.parametrize("words", [CLAIM, UPDATE, ("release",)])
@pytest.mark.parametrize("level", ["on", "weird", "", None, RuntimeError("unreadable")])
def test_anything_but_an_air_gap_level_of_off_refuses(
    node, monkeypatch, capsys, level, words
) -> None:
    def answer(cls):
        if isinstance(level, Exception):
            raise level
        return level

    node.switch(ON)
    monkeypatch.setattr(AirgappedResolver, "level", classmethod(answer))
    assert run(*words) == 1
    assert "/airgapped is on" in capsys.readouterr().out
    assert node.ran() == []


def test_the_binarys_exit_code_is_the_commands(node) -> None:
    node.install(1)
    assert run("release") == 1
    assert len(node.ran()) == 1


def test_a_missing_binary_is_said(node, capsys) -> None:
    node.binary.unlink()
    assert run("release") == 1
    assert "ragon-name is not installed" in capsys.readouterr().out


def test_the_other_words_of_the_group_still_parse(node, capsys) -> None:
    with pytest.raises(SystemExit) as exit_info:
        main(["web", "public", "name"])
    assert exit_info.value.code == 2
    assert "claim" in capsys.readouterr().err
