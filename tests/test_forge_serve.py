"""`ForgeServe`: the node-side forced command hands every `forge-*` request to one handler.

Each handler is a stand-in that records its arguments; the refusals write `REFUSAL` to stderr
and exit `REFUSED` (2). Nothing here reaches a network, a container or a node.
"""

import io
import sys

import pytest

from dreamference.forge.forge_backup import ForgeBackup
from dreamference.forge.forge_mirrors import ForgeMirrors
from dreamference.forge.forge_move import ForgeMove
from dreamference.forge.forge_serve import REFUSAL, REFUSED, ForgeServe

HANDLERS = [
    (ForgeMirrors, "serve_plan"),
    (ForgeMirrors, "serve_apply"),
    (ForgeBackup, "receive"),
    (ForgeMove, "serve_restore"),
    (ForgeMove, "serve_promote"),
    (ForgeMove, "serve_hand_over"),
    (ForgeMove, "freeze"),
    (ForgeMove, "serve_become_mirror"),
]


@pytest.fixture
def seen(monkeypatch):
    """Every handler records `(name, *arguments)` and answers 0."""
    log = []
    monkeypatch.setattr(sys, "stdin", io.TextIOWrapper(io.BytesIO(b"the plan")))
    for owner, name in HANDLERS:
        monkeypatch.setattr(
            owner, name, classmethod(lambda cls, *a, _name=name: log.append((_name, *a)) or 0)
        )
    return log


def test_serve_routes_each_operation_to_its_own_handler(seen):
    routes = [
        ("forge-mirror-plan", [], ("serve_plan",)),
        ("forge-restore", ["set-1"], ("serve_restore", "set-1", None)),
        ("forge-restore", ["set-1", "n-2"], ("serve_restore", "set-1", "n-2")),
        ("forge-promote", [], ("serve_promote",)),
        ("forge-hand-over", [], ("serve_hand_over",)),
        ("forge-unfreeze", [], ("freeze", False)),
        ("forge-become-mirror", ["n-2", "forge-b"], ("serve_become_mirror", "n-2", "forge-b")),
    ]
    for operation, arguments, expected in routes:
        seen.clear()
        assert ForgeServe.serve(operation, arguments) == 0
        assert seen == [expected], (operation, seen)


def test_serve_apply_reads_the_plan_from_the_text_stdin(seen):
    assert ForgeServe.serve("forge-mirror-apply", []) == 0
    assert seen == [("serve_apply", "the plan")]


def test_serve_receives_a_backup_set_from_the_raw_stdin(seen):
    assert ForgeServe.serve("forge-backup-receive", ["set-1"]) == 0
    assert seen == [("receive", "set-1", sys.stdin.buffer)]


def test_serve_move_refuses_an_unknown_operation(seen, capsys):
    assert ForgeServe.serve_move("forge-shell", []) == REFUSED
    assert ForgeServe.serve("forge-shell", []) == REFUSED
    assert capsys.readouterr().err == 2 * (REFUSAL + "\n")
    assert seen == []


@pytest.mark.parametrize(
    ("operation", "arguments"),
    [
        ("forge-mirror-plan", ["extra"]),
        ("forge-mirror-apply", ["extra"]),
        ("forge-restore", []),
        ("forge-restore", ["set-1", "n-2", "extra"]),
        ("forge-promote", ["extra"]),
        ("forge-hand-over", ["extra"]),
        ("forge-unfreeze", ["extra"]),
        ("forge-become-mirror", ["n-2"]),
        ("forge-become-mirror", ["n-2", "forge-b", "extra"]),
    ],
)
def test_serve_refuses_an_operation_with_the_wrong_arguments(seen, capsys, operation, arguments):
    assert ForgeServe.serve(operation, arguments) == REFUSED
    assert capsys.readouterr().err == REFUSAL + "\n"
    assert seen == []


def test_serve_restores_a_set_without_a_node_when_one_is_not_named(seen):
    assert ForgeServe.serve("forge-restore", ["set-1"]) == 0
    assert seen == [("serve_restore", "set-1", None)]
