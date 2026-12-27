"""The node's shared app-server, started with the gate (spec §7.1 A3, A4, A7).

All mocked: systemctl is the gate's seam, the socket folders live in the test's tmp dir.
"""

import os
import re
import stat
import sys
from pathlib import Path

import pytest

from dreamference.config import ConfigPathResolver
from dreamference.node.node_settings import ROLE_PRIMARY, ROLE_SECONDARY, NodeSettings
from dreamference.runner.codex_installer import CodexInstaller
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate

APP_SERVER_RS = Path(__file__).resolve().parents[1] / "ragon-rs" / "web" / "src" / "app_server.rs"


@pytest.fixture
def folders(tmp_path, monkeypatch):
    runtime = tmp_path / "run"
    runtime.mkdir(mode=0o700)
    daemon = tmp_path / "codex-daemon"
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(runtime))
    monkeypatch.setattr(ModelGate, "app_server_daemon_dir", classmethod(lambda cls: daemon))
    return runtime / "ragon", daemon


@pytest.fixture
def systemd(tmp_path, monkeypatch, folders):
    calls: list[tuple[str, ...]] = []
    ragon = tmp_path / "bin" / "ragon"
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: str(ragon)))
    monkeypatch.setattr(model_gate.shutil, "which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(ModelGate, "systemctl", classmethod(lambda cls, *a: calls.append(a) or 0))
    return calls


def stage_switch(tmp_path, monkeypatch, agent: str):
    """What a start of the gate stages from the agent's configuration."""
    home = tmp_path / "agent"
    home.mkdir()
    (home / "config.toml").write_text(f"[features]\nremote_sessions = {agent}\n", encoding="utf-8")
    monkeypatch.setenv("CODEX_HOME", str(home))
    monkeypatch.setattr(model_gate, "GATE_DIR", tmp_path / "gate")
    ModelGate.write_remote_session_features()


def unit_file() -> Path:
    return Path.home() / ".config" / "systemd" / "user" / model_gate.APP_SERVER_UNIT


def test_the_shared_server_is_a_user_unit_of_the_gates_user(systemd, folders):
    assert ModelGate.start_app_server(8000)
    # A user unit (no User=, under ~/.config/systemd/user) runs as the user who ran the gate's start,
    # and the gate's container runs as that same uid:gid (A4).
    text = unit_file().read_text(encoding="utf-8")
    assert "User=" not in text and "Group=" not in text
    gate = ModelGate.run_command(8000, "image")
    if hasattr(os, "getuid") and hasattr(os, "getgid"):
        assert gate[gate.index("--user") + 1] == f"{os.getuid()}:{os.getgid()}"
    else:
        assert "--user" not in gate
    assert ("enable", model_gate.APP_SERVER_UNIT) in systemd
    assert ("restart", model_gate.APP_SERVER_UNIT) in systemd
    assert "Environment=DREAMFERENCE_VLLM_HOST=http://localhost:8000" in text
    assert "Environment=RAGON_SHARED_REALTIME_PORT=0" in text
    assert "SyslogIdentifier=ragon-app-server" in text


@pytest.mark.parametrize(
    ("config", "role", "expected"),
    [
        (("true", "8166"), ROLE_PRIMARY, 8166),
        (("true", '"8166"'), ROLE_PRIMARY, 0),
        (("false", "8166"), ROLE_PRIMARY, 0),
        (("true", "true"), ROLE_PRIMARY, 0),
        (("true", "65536"), ROLE_PRIMARY, 0),
        (("true", "8166"), ROLE_SECONDARY, 0),
    ],
)
def test_shared_realtime_takes_the_agents_switch_and_the_primary_users_port(
    systemd, tmp_path, monkeypatch, config, role, expected
):
    enabled, port = config
    stage_switch(tmp_path, monkeypatch, enabled)
    # The node's own configuration says the opposite: only its port counts.
    other = "false" if enabled == "true" else "true"
    user_config = tmp_path / "user.toml"
    user_config.write_text(
        f"[features]\nremote_sessions = {other}\n[remote_sessions]\nrealtime_port = {port}\n",
        encoding="utf-8",
    )
    repository_config = tmp_path / "dreamference.toml"
    repository_config.write_text(
        "[features]\nremote_sessions = true\n[remote_sessions]\nrealtime_port = 8199\n",
        encoding="utf-8",
    )
    monkeypatch.chdir(tmp_path)
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: user_config)
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    assert ModelGate.start_app_server(8000)
    assert f"Environment=RAGON_SHARED_REALTIME_PORT={expected}\n" in unit_file().read_text(
        encoding="utf-8"
    )


@pytest.mark.parametrize(
    ("setting", "named"),
    [
        (('realtime_port = "8166"', ROLE_PRIMARY), "'8166'"),
        (("realtime_port = true", ROLE_PRIMARY), "'True'"),
        (("realtime_port = 65536", ROLE_PRIMARY), "'65536'"),
        (("realtime_port = 0", ROLE_PRIMARY), "'0'"),
        (("realtime_port = 8166", ROLE_PRIMARY), None),
        (("", ROLE_PRIMARY), None),
        (('realtime_port = "8166"', ROLE_SECONDARY), None),
    ],
)
def test_a_start_names_a_realtime_port_that_is_not_a_port(
    systemd, tmp_path, monkeypatch, capsys, setting, named
):
    line, role = setting
    user_config = tmp_path / "user.toml"
    user_config.write_text(f"[remote_sessions]\n{line}\n", encoding="utf-8")
    stage_switch(tmp_path, monkeypatch, "true")
    monkeypatch.setattr(ConfigPathResolver, "user_path", lambda: user_config)
    monkeypatch.setattr(NodeSettings, "role", lambda: role)
    assert ModelGate.start_app_server(8000)
    said = [row for row in capsys.readouterr().out.splitlines() if "realtime_port" in row]
    if named is None:
        assert said == []
    else:
        assert (
            len(said) == 1 and f"realtime_port = {named} in {user_config} is not a port" in said[0]
        )


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="ModelGate shared app-server systemd user unit and Unix domain socket path are Linux-only",
)
def test_the_shared_server_listens_where_ragon_web_looks_with_feedback_and_realtime_off(
    systemd, folders
):
    ModelGate.start_app_server(8000)
    runtime, _ = folders
    exec_start = next(
        line
        for line in unit_file().read_text(encoding="utf-8").splitlines()
        if line.startswith("ExecStart=")
    )
    assert "-c feedback.enabled=false" in exec_start
    assert "-c features.realtime_conversation=false" in exec_start
    assert exec_start.endswith(f"app-server --listen unix://{runtime / 'app-server.sock'}")


@pytest.mark.skipif(
    sys.platform == "win32",
    reason="ModelGate shared app-server systemd user unit lifecycle is Linux-only",
)
def test_an_unchanged_unit_is_started_not_restarted(systemd):
    ModelGate.start_app_server(8000)
    systemd.clear()
    assert ModelGate.start_app_server(8000)
    assert ("start", model_gate.APP_SERVER_UNIT) in systemd
    assert all(call[0] not in {"restart", "daemon-reload"} for call in systemd)


def test_the_socket_folders_are_private_and_not_mounted_into_the_gate(systemd, folders):
    # A restart policy would make Docker recreate a missing mount source as root after a reboot.
    runtime, daemon = folders
    assert ModelGate.prepare_app_server_dirs()
    for folder in (runtime, daemon):
        assert folder.is_dir()
        if os.name == "posix":
            assert stat.S_IMODE(folder.stat().st_mode) == 0o700
    command = ModelGate.run_command(8000, "image")
    assert not any(str(folder) in word for folder in (runtime, daemon) for word in command)
    # The container is given the relay's socket instead, in the gate's own folder on disk. Off POSIX
    # there is no shared app-server to name.
    named = [word for word in command if "RAGON_APP_SERVER_SOCKET" in word]
    relay = "RAGON_APP_SERVER_SOCKET=/ragon-gate/runtime/app-server.sock"
    assert named == ([relay] if os.name == "posix" else [])
    assert not hasattr(ModelGate, "app_server_mounts")


def test_without_a_launcher_the_gate_creates_no_folder(folders):
    # Installed nowhere (as in every test): the gate's command does not depend on the host.
    runtime, daemon = folders
    assert ModelGate.app_server_launcher() is None
    assert not runtime.exists() and not daemon.exists()


def test_unit_words_escape_specifiers_variables_and_quotes():
    assert ModelGate.unit_word("/opt/ragon") == "/opt/ragon"
    assert ModelGate.unit_word("/a b/100%$x") == '"/a b/100%%$$x"'
    assert ModelGate.unit_word('a"b\\c') == '"a\\"b\\\\c"'


def test_without_ragon_or_systemd_nothing_is_written(systemd, monkeypatch):
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    assert not ModelGate.start_app_server(8000)
    assert systemd == []
    assert not unit_file().exists()


@pytest.mark.skipif(not APP_SERVER_RS.is_file(), reason="release install: no ragon-rs source")
def test_the_gate_and_ragon_web_pass_the_same_settings():
    source = APP_SERVER_RS.read_text(encoding="utf-8")
    block = re.search(r"pub const SHARED_SETTINGS[^=]*=\s*\[(.*?)\];", source, re.S)
    assert block is not None
    assert tuple(re.findall(r'"([^"]+)"', block.group(1))) == model_gate.APP_SERVER_SETTINGS
