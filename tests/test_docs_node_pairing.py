"""The node pairing guide says what the code does (ragon-tracker#380)."""

from __future__ import annotations

import json
import re
from pathlib import Path
from typing import Final

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_settings import LEGACY_PAIRING_NOTICES, NODE_PAIRING_V2, NodeSettings
from dreamference.node.pairing_requests import MAX_PENDING, PENDING_TTL_S

REPO: Final[Path] = Path(__file__).resolve().parents[1]
NUMBERS: Final[dict[int, str]] = {5: "five", 600: "ten\nminutes"}


def _read(path: str) -> str:
    return (REPO / path).read_text(encoding="utf-8")


def _guide() -> str:
    """The pairing section of the node guide."""
    text = _read("docs/nodes/connect.md")
    return text[text.index("{#pairing-by-request}") : text.index("## Restarting a hung node")]


@pytest.mark.parametrize("enabled", [False, True])
def test_the_new_commands_exist_only_with_the_switch_on(
    monkeypatch: pytest.MonkeyPatch, enabled: bool
) -> None:
    monkeypatch.setattr(NodeSettings, "features", lambda: {NODE_PAIRING_V2: enabled})
    parser = DreamferenceCLIController.build_parser()
    commands = [
        ["node", "push", "new-node", "--user", "me", "--identity", "key"],
        ["node", "request"],
        ["node", "approve", "0" * 32],
    ]
    for command in commands:
        assert f"node {command[1]}" in _guide()
        if enabled:
            assert parser.parse_args(command).node_command == command[1]
        else:
            with pytest.raises(SystemExit):
                parser.parse_args(command)


def test_limits_and_the_removal_release_match_the_code() -> None:
    guide = _guide()
    assert f"At most {NUMBERS[MAX_PENDING]} requests wait at once" in guide
    assert f"waits for {NUMBERS[PENDING_TTL_S]}" in guide.replace("ten\n   minutes", "ten\nminutes")
    removal = guide[guide.index("### What goes away in 0.9.13") :].replace("\n", " ")
    for command, notice in LEGACY_PAIRING_NOTICES.items():
        assert "goes away in 0.9.13" in notice
        assert f"`ragon-admin {command}`" in removal


def test_the_places_to_approve_match_the_product() -> None:
    guide = _guide()
    title = json.loads(_read("desktop/ui/i18n/en.json"))["admin.nodes.pairingText.title"]
    assert f"**{title}**" in guide
    adapters = re.search(
        r"const NODE_PAIR_KINDS[^=]*= \[([^\]]*)\]", _read("ragon-rs/chat/src/hub.rs")
    )
    assert adapters, "the list of messengers that show a pairing approval has moved"
    for name in re.findall(r'"(\w+)"', adapters[1]):
        assert name.capitalize() in guide
    assert "react ✅ to approve" in _read("ragon-rs/signal/src/serve.rs")


def test_the_ssh_undo_commands_are_the_installers_own() -> None:
    guide = _guide()
    assert "--undo-remote-login" in guide and "--undo-remote-login" in _read("install.sh")
    assert "-UndoSsh" in guide and "[switch]$UndoSsh" in _read("install.ps1")
    assert "-UndoSsh" in _read("docs/nodes/windows.md")
