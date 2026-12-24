"""Every command that a text of the pairing names is one that the command line takes (tracker #1559).

The commands are read from the texts in the sources: pairing, renewal, push, removal and completion.
A `ragon` command is the launcher's, so ragon-rs/src/pairing_commands_tests.rs checks it.
"""

import ast
import re
import shlex
from collections.abc import Iterator
from pathlib import Path

import pytest

from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_settings import NODE_PAIRING_V2, NodeSettings

ROOT = Path(__file__).resolve().parents[1]
RUST_TEST = ROOT / "ragon-rs/src/pairing_commands_tests.rs"
MODULES = [
    "cluster_join",
    "cluster_role",
    "cluster_upgrade",
    "join_transport",
    "key_line",
    "node_admin_runtime",
    "node_certificate",
    "node_certificate_receiver",
    "node_leave",
    "node_pairing",
    "node_pairing_admin",
    "node_pool_check",
    "node_push_session",
    "node_remote",
    "node_remove",
    "node_serve",
    "node_settings",
    "old_way_nodes",
    "pairing_completion",
    "pairing_proof",
    "pairing_requests",
    "primary_link",
    "removed_nodes",
    "secondary_pairing",
    "unpaired_node",
]
# The web server says these on a primary, or on an unpaired Linux node.
WEB = ("web/src/primary_only.rs", "web/src/admin/hop.rs")
# What a place in a text can hold, where any value will not do.
VALUES = {"step": ("add", "upgrade"), "BECOME_PRIMARY": ("become-primary",)}
# A whole command from elsewhere: a constant or a function whose own text is read here, and the push,
# which tests/test_node_pairing.py reads back.
WHOLE = {"cls.command", "command", "again", "give_up"}
# Named, but not for anybody to type.
NO_COMMAND = {
    "ragon-admin node",  # "This key can ask it for `ragon-admin node` operations"
    "ragon holds VALUE. Run this command again in a moment",  # "another ragon holds the lock"
    "ragon node serve-job",  # the forced command of a key
}
SYSTEM = {"sudo apt install openssh-server"}
COMMAND = re.compile(r"(?<![\w\-/.])ragon(?:-admin)? [^`\"\n;:(]*")
PART = re.compile(r"`(?:node|server) [^`]*`|(?i:\brun (?:the same )?node \w+)")
# They exist only while node_pairing_v2 is on, and so does the code that names them.
SWITCHED = {
    ("node_pairing_admin", "approve"),
    ("node_settings", "push"),
    ("node_settings", "request"),
    ("secondary_pairing", "request"),
    ("unpaired_node", "request"),
    ("web/src/primary_only.rs", "request"),
}


def _python_texts(module: str) -> Iterator[str]:
    tree = ast.parse((ROOT / f"dreamference/node/{module}.py").read_text(encoding="utf-8"))
    skipped = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.Expr):  # a docstring
            skipped.add(node.value)
        elif isinstance(node, ast.JoinedStr):
            skipped.update(node.values)
    for node in ast.walk(tree):
        if node in skipped:
            continue
        if isinstance(node, ast.JoinedStr):
            yield "".join(
                part.value
                if isinstance(part, ast.Constant)
                else "{" + ast.unparse(part.value) + "}"
                for part in node.values
            )
        elif isinstance(node, ast.Constant) and isinstance(node.value, str):
            yield node.value


def _rust_text(file: str) -> str:
    source = (ROOT / "ragon-rs" / file).read_text(encoding="utf-8")
    source = source.split("\n#[cfg(test)]\nmod ")[0]
    source = re.sub(r"(?m)^\s*//.*$", "", source)
    return re.sub(r"\\\n\s*", "", source).replace("\\n", "\n")


def _filled(text: str) -> Iterator[str]:
    """The text with a value in each place, once for each value that matters."""
    places = [name for name in VALUES if "{" + name + "}" in text]
    if places:
        for value in VALUES[places[0]]:
            yield from _filled(text.replace("{" + places[0] + "}", value))
        return
    # The notice of a command that leaves names it, and then the one to run instead.
    text = re.sub(r"`[^`]*` goes away", "", text)
    yield re.sub(r"\{[^{}]*\}|<[^<>\n]*>", "VALUE", text)


def _texts() -> Iterator[tuple[str, str]]:
    for module in MODULES:
        for text in _python_texts(module):
            yield module, text
    for file in [*_rust_files(), *WEB]:
        yield file, _rust_text(file)


def _rust_files() -> list[str]:
    files = re.findall(
        r'^    \("([^"]+)", include_str!', RUST_TEST.read_text(encoding="utf-8"), re.M
    )
    assert len(files) > 5, files
    return files


def _commands() -> set[tuple[str, str]]:
    """Each command with the file that names it."""
    return {
        (file, command)
        for file, text in _texts()
        for filled in _filled(text)
        for found in COMMAND.findall(filled)
        if (command := found.rstrip(" .")) not in NO_COMMAND
    }


def _is_read(command: str) -> bool:
    try:
        DreamferenceCLIController.build_parser().parse_args(shlex.split(command)[1:])
    except (SystemExit, ValueError):
        return False
    return True


@pytest.fixture
def switch(monkeypatch):
    features = NodeSettings.features()

    def turn(on: bool) -> None:
        monkeypatch.setattr(NodeSettings, "features", lambda: {**features, NODE_PAIRING_V2: on})

    return turn


def test_the_command_line_takes_every_command_that_a_text_names(switch, capsys):
    named = {(file, command) for file, command in _commands() if command.startswith("ragon-admin ")}
    # What the reader above must find: in backticks, after a colon, over two literals, in Rust.
    for known in (
        ("node_settings", "ragon-admin node push VALUE --user VALUE --identity VALUE"),
        ("node_certificate", "ragon-admin node certificates --renew"),
        ("cluster_upgrade", "ragon-admin node upgrade VALUE"),
        ("remote-node/src/pairing_request.rs", "ragon-admin node remove VALUE --local-only"),
    ):
        assert known in named, sorted(named)
    switch(True)
    read = {command: _is_read(command) for _, command in named}
    assert not sorted(place for place in named if not read[place[1]]), capsys.readouterr().err[
        -2000:
    ]
    switch(False)
    read = {command: _is_read(command) for command in read}
    gone = {(file, command.split()[2]) for file, command in named if not read[command]}
    assert gone == SWITCHED


def test_no_text_names_a_part_of_a_command():
    parts = [(file, part) for file, text in _texts() for part in PART.findall(text)]
    assert not parts
    for file, text in _texts():
        for quoted in re.findall(r"`\{([^{}`]*)\}`", text):
            assert quoted in WHOLE, (file, quoted)
        for quoted in re.findall(r"`(sudo [^`]*)`", text):
            assert quoted in SYSTEM or quoted.startswith("sudo ragon"), (file, quoted)


def test_the_launchers_commands_in_python_are_checked_there():
    source = RUST_TEST.read_text(encoding="utf-8")
    (listed,) = re.findall(r"const FROM_PYTHON: .*? = \[(.*?)\];", source, re.S)
    named = {
        command for file, command in _commands() if file in MODULES and command.startswith("ragon ")
    }
    assert named == set(re.findall(r'"([^"]+)"', listed))
