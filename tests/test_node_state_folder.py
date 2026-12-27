"""One rule for the state folder of this machine's node, shared with the launcher and the web server.

The cases are ragon-rs/vectors/node-state-folder.json; ragon-rs/supervisor/src/node_state_folder.rs runs them too.
"""

import json
import sys
import types
from pathlib import Path

import pytest

from dreamference.audit.egress_audit import EgressAudit

VECTORS = Path(__file__).parents[1] / "ragon-rs" / "vectors" / "node-state-folder.json"
KEY = r"SYSTEM\CurrentControlSet\Services"


def _node_line(name: str, state: Path) -> str:
    return f'"/x/ragon.exe" server run --service --name {name} --state-dir "{state}" -- engine.exe'


class _Registry(types.ModuleType):
    """The part of `winreg` that lists services; a line of None is closed to this account."""

    HKEY_LOCAL_MACHINE = 1

    def __init__(self, services: dict[str, str | None]) -> None:
        super().__init__("winreg")
        self.services = services

    class _Key:
        def __init__(self, name: str) -> None:
            self.name = name

        def __enter__(self) -> "_Registry._Key":
            return self

        def __exit__(self, *_exc: object) -> None:
            return None

    def OpenKey(self, parent: object, path: str) -> "_Registry._Key":  # noqa: N802 - winreg's name
        if parent == self.HKEY_LOCAL_MACHINE:
            assert path == KEY
            return self._Key("")
        if self.services[path] is None:
            raise PermissionError(13, "closed")
        return self._Key(path)

    def EnumKey(self, _key: object, index: int) -> str:  # noqa: N802 - winreg's name
        names = list(self.services)
        if index >= len(names):
            raise OSError(259, "no more data")
        return names[index]

    def QueryValueEx(self, key: "_Registry._Key", value: str) -> tuple[str, int]:  # noqa: N802
        assert value == "ImagePath"
        line = self.services[key.name]
        if not line:
            raise FileNotFoundError(2, "no such value")
        return line, 2


def _node(root: Path, folder: str, running: bool = True) -> Path:
    """A node's data with a bridge that has its token, and its supervisor's state in `folder`."""
    (root / "secrets").mkdir(parents=True, exist_ok=True)
    (root / "secrets" / "telegram-bot-token").write_text("123456:ABCDEF-test-token\n")
    state = root / folder
    state.mkdir(parents=True, exist_ok=True)
    cards = [{"id": "bridge-telegram", "running": running}]
    (state / "sidecars-state.json").write_text(json.dumps(cards))
    return state


@pytest.fixture
def machine(monkeypatch: pytest.MonkeyPatch) -> pytest.MonkeyPatch:
    """A machine without systemd whose environment names no node."""
    for name in ("RAGON_NODE_DIR", "RAGON_NODE_STATE_DIR"):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setattr("dreamference.audit.egress_audit.shutil.which", lambda _name: None)
    return monkeypatch


@pytest.fixture
def windows(machine: pytest.MonkeyPatch, tmp_path: Path):
    """Windows with the given services; a node's data is in `<tmp>/Ragon` unless its service says other."""

    def with_services(services: dict[str, str | None]) -> None:
        machine.setattr(sys, "platform", "win32")
        machine.setenv("PROGRAMDATA", str(tmp_path))
        machine.setitem(sys.modules, "winreg", _Registry(services))

    (tmp_path / "Ragon").mkdir()
    (tmp_path / "Ragon" / "node-id").write_text("node\n")
    return with_services


def _said() -> str:
    return "\n".join(EgressAudit.declared_exceptions())


def test_the_audit_finds_the_bridge_in_the_folder_that_the_supervisor_names(machine, tmp_path):
    _node(tmp_path, "node", running=False)  # another service's
    state = _node(tmp_path, "two")
    machine.setenv("RAGON_NODE_DIR", str(tmp_path))
    machine.setenv("RAGON_NODE_STATE_DIR", str(state))
    assert EgressAudit.supervised_telegram_running() is True
    assert "bridge-telegram" in _said() and "Not checked" not in _said()


def test_the_usual_folder_still_works(machine, tmp_path):
    _node(tmp_path, "node")
    machine.setenv("RAGON_NODE_DIR", str(tmp_path))
    assert "bridge-telegram" in _said() and "Not checked" not in _said()


@pytest.mark.parametrize("where", ["Ragon/two", "elsewhere/two"])
def test_the_audit_finds_the_bridge_of_the_installed_windows_service(windows, tmp_path, where):
    state = tmp_path / where
    _node(state.parent, state.name)
    windows(
        {
            "Spooler": r"%SystemRoot%\spoolsv.exe",
            "driver": "",
            "my-node": _node_line("my-node", state),
        }
    )
    assert EgressAudit.supervised_telegram_running() is True
    assert "bridge-telegram" in _said() and "Not checked" not in _said()


def test_an_audit_that_finds_no_state_folder_does_not_come_out_clean(machine, tmp_path):
    state = _node(tmp_path, "two")
    machine.setenv("RAGON_NODE_DIR", str(tmp_path))  # a supervisor from before 0.9.12
    said = _said()
    assert "Not checked" in said and str(tmp_path / "node") in said, said
    # Without a bot token there is no bridge that could send.
    (tmp_path / "secrets" / "telegram-bot-token").unlink()
    assert state.is_dir() and _said() == ""


@pytest.mark.parametrize("closed", [True, False])
def test_an_audit_that_cannot_tell_which_service_it_is_does_not_come_out_clean(
    windows, tmp_path, closed
):
    root = tmp_path / "Ragon"
    _node(root, "node", running=False)
    two = _node(root, "two")
    windows(
        {
            "one": None if closed else _node_line("one", root / "node"),
            "two": _node_line("two", two),
        }
    )
    assert EgressAudit.supervised_telegram_running() is False
    assert "Not checked" in _said() and "which" in _said()


def test_the_rule_of_the_launcher_and_this_one_are_the_same():
    from dreamference.chat.node_state_folder import NodeStateFolder

    vectors = json.loads(VECTORS.read_text(encoding="utf-8"))
    for case in vectors["cases"]:
        found = NodeStateFolder.judge(
            Path(vectors["root"]),
            case["named"],
            [(name, line) for name, line in case["services"]],
            supervised=case["supervised"],
            rescue=vectors["rescue"],
        )
        expected = case["folder"] and Path(case["folder"])
        assert found == expected, case["name"]
