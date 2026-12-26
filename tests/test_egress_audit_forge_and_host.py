"""The egress audit's forge line, its phone notification line, its default model server and what it may not read."""

import os
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest

from dreamference.audit import EgressAudit, StraceParser
from dreamference.audit.egress_audit import CHAT_UNIT, MATRIX_PROXY_UNIT
from dreamference.audit.egress_trace import EgressTrace
from dreamference.config import DreamferenceConfig
from dreamference.forge.forge_github_mirror import ForgeGithubMirror
from dreamference.forge.forge_settings import ROLE_RECORD, ForgeSettings
from dreamference.forge.forge_settings import UNIT as FORGE_UNIT


@pytest.fixture(autouse=True)
def _no_node_of_this_machine(monkeypatch, tmp_path):
    """A node installed here is not the test's: Windows looks for one in `%ProgramData%` (#3479)."""
    monkeypatch.setenv("PROGRAMDATA", str(tmp_path / "ProgramData"))


def forge(monkeypatch, enabled=True, role=ROLE_RECORD, mirror=True, airgapped=False, hosts=("gh",)):
    monkeypatch.setattr(EgressAudit, "_unit_enabled", classmethod(lambda cls, unit, user: enabled))
    monkeypatch.setattr(ForgeSettings, "role", classmethod(lambda cls: role))
    monkeypatch.setattr(ForgeGithubMirror, "settings", classmethod(lambda cls: {"enabled": mirror}))
    monkeypatch.setattr(ForgeGithubMirror, "destinations", classmethod(lambda cls: list(hosts)))
    monkeypatch.setattr(ForgeGithubMirror, "airgapped", classmethod(lambda cls: airgapped))


@pytest.mark.parametrize("systemctl", ["/usr/bin/systemctl", None])
def test_phone_notifications_are_declared_only_while_they_can_be_sent(
    monkeypatch, tmp_path, systemctl
):
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    monkeypatch.setattr("shutil.which", lambda *a, **k: systemctl)
    monkeypatch.setattr(EgressAudit, "_unit_enabled", classmethod(lambda cls, unit, user: False))
    monkeypatch.setattr(EgressAudit, "_bridge_exceptions", classmethod(lambda cls: []))
    (tmp_path / "web").mkdir()
    on = "[features]\nremote_sessions = true\n"
    files = {"web/phone-push-key": "00", "web/phone-page": "", "config.toml": on}
    for name, text in files.items():
        (tmp_path / name).write_text(text)
    # Through the audit's own list, as `ragon-admin audit egress` prints it.
    [line] = [line for line in EgressAudit.declared_exceptions() if "Phone notifications" in line]
    assert "push service" in line and "/airgapped on" in line
    for name, text in files.items():
        (tmp_path / name).unlink()
        assert EgressAudit.phone_push_lines() == [], name
        (tmp_path / name).write_text(text)
    for off in ("[features]\nremote_sessions = false\n", 'features = "x"\n', "not toml"):
        (tmp_path / "config.toml").write_text(off)
        assert EgressAudit.phone_push_lines() == [], off


def test_no_forge_line_when_its_unit_is_off(monkeypatch):
    forge(monkeypatch, enabled=False)
    assert EgressAudit.forge_lines() == []


def test_the_forge_line_names_every_mirror_destination_and_the_air_gap(monkeypatch):
    forge(monkeypatch, airgapped=True, hosts=("github.com/a", "github.com/b"))
    [line] = EgressAudit.forge_lines()
    assert "pushes to github.com/a, github.com/b (stopped: /airgapped is on)" in line


@pytest.mark.parametrize(
    "arguments",
    [{"mirror": False}, {"role": "replica"}, {"role": None}, {"hosts": ()}],
)
def test_a_forge_without_an_active_mirror_reaches_nothing_outside_the_lan(monkeypatch, arguments):
    forge(monkeypatch, **arguments)
    [line] = EgressAudit.forge_lines()
    assert "no outbound mirror is configured" in line


def test_the_audit_asks_the_configured_model_server_when_none_is_given(monkeypatch, capsys):
    monkeypatch.setattr("shutil.which", lambda name: "/usr/bin/strace")
    monkeypatch.setattr(
        EgressAudit,
        "trace_session",
        classmethod(lambda cls, *args, **kwargs: (EgressTrace(), False, None)),
    )
    EgressAudit.run(ragon_bin="/opt/ragon")
    assert f"against {DreamferenceConfig().vllm_host} " in capsys.readouterr().out


UNITS = (CHAT_UNIT, MATRIX_PROXY_UNIT, FORGE_UNIT)
# What each exception is read from (tracker #3651), below the home folder.
READ = {
    ".ragon/chat/telegram.json": '{"token": "1:SYNTHETIC"}',
    ".ragon/chat/secrets/telegram-bot-token": "1:SYNTHETIC",
    ".config/dreamference/secrets/telegram-bot-token": "1:SYNTHETIC",
    ".ragon/chat/discord.json": '{"token": "SYNTHETIC"}',
    ".ragon/chat/kakao.json": '{"enabled": true}',
    ".ragon/chat/wechat.json": '{"enabled": true}',
    ".ragon/chat/matrix-admin.json": '{"push": true}',
    ".config/dreamference/web-public.toml": "",
    ".config/dreamference/node-advertise.json": "{}",
    ".config/dreamference/forge/state.json": '{"role": "record"}',
    ".config/dreamference/forge/github-mirror.json": '{"enabled": true}',
    ".config/dreamference/forge/repositories.json": '{"repositories": {}}',
    ".config/systemd/user/other.service": "",
    "gate/placement.json": "{}",
    "gate/node-settings.json": "{}",
    "etc/multi-user.target.wants/other.service": "",
    "run/multi-user.target.requires/other.service": "",
    ".ragon/config.toml": "[features]\nremote_sessions = true\n",
    ".ragon/web/phone-push-key": "00",
    ".ragon/web/phone-page": "",
}


@pytest.fixture
def home(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> Path:
    """A home where every exception is set up, on a machine with systemd."""
    folder = tmp_path / "home"
    for name, text in READ.items():
        (folder / name).parent.mkdir(parents=True, exist_ok=True)
        (folder / name).write_text(text, encoding="utf-8")
        (folder / name).chmod(0o600)
    monkeypatch.setenv("HOME", str(folder))
    monkeypatch.setenv("CODEX_HOME", str(folder / ".ragon"))
    monkeypatch.delenv("RAGON_NODE_DIR", raising=False)
    monkeypatch.setattr("dreamference.vllm_server.model_gate.GATE_DIR", folder / "gate")
    monkeypatch.setattr(EgressAudit, "SYSTEMD_SYSTEM_DIR", str(folder / "etc"))
    monkeypatch.setattr(EgressAudit, "SYSTEMD_RUNTIME_DIR", str(folder / "run"))
    monkeypatch.setattr(ForgeGithubMirror, "airgapped", classmethod(lambda cls: False))
    monkeypatch.setattr(
        EgressAudit, "_unit_enabled", classmethod(lambda cls, unit, user: unit in UNITS)
    )
    return folder


@pytest.fixture
def close_access() -> Iterator[Callable[[Path], None]]:
    """Take every right away from a real file or folder, and give it back afterwards."""
    if not hasattr(os, "geteuid") or os.geteuid() == 0:
        pytest.skip("a mode refuses nothing here")
    closed: list[tuple[Path, int]] = []

    def close(path: Path) -> None:
        closed.append((path, path.stat().st_mode))
        path.chmod(0)

    try:
        yield close
    finally:
        for path, mode in reversed(closed):
            path.chmod(mode)


def clean_audit(monkeypatch: pytest.MonkeyPatch, systemd: bool = True) -> tuple[int, list[str]]:
    """`EgressAudit.run` with its own judge and report, over a session that stayed at home."""
    trace = StraceParser.parse(
        "7 connect(3, {sa_family=AF_INET, sin_port=htons(8000), "
        'sin_addr=inet_addr("127.0.0.1")}, 16) = 0\n'
        '7 execve("/bin/true", ["true"], 0x0 /* 1 var */) = 0\n'
    )
    here = ("strace", "systemctl") if systemd else ("strace",)
    said: list[str] = []
    monkeypatch.setattr("shutil.which", lambda name, *a, **k: name if name in here else None)
    monkeypatch.setattr("dreamference.audit.egress_audit._say", said.append)
    monkeypatch.setattr(EgressAudit, "trace_session", lambda *a, **k: (trace, True, None))
    return EgressAudit.run(ragon_bin="ragon", vllm_host="http://127.0.0.1:8000"), said


def test_an_audit_that_may_read_every_exception_passes(
    home: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    code, said = clean_audit(monkeypatch)
    assert code == 0, said
    assert not any("Not checked" in line for line in said), said
    for name in ("Telegram", "Discord", "Kakao", "WeChat", "push is on", "Phone notifications"):
        assert any(name in line for line in said), name


@pytest.mark.parametrize(
    "closed",
    [
        *(name for name in READ if not name.endswith(("other.service", "push-key", "phone-page"))),
        ".ragon/chat",
        ".ragon/chat/secrets",
        ".ragon/web",
        ".config/dreamference/forge",
        ".config/systemd/user",
        "gate",
        "etc",
        "etc/multi-user.target.wants",
        "run",
        "run/multi-user.target.requires",
    ],
)
def test_an_audit_that_may_not_read_an_exception_does_not_pass(
    home: Path,
    monkeypatch: pytest.MonkeyPatch,
    close_access: Callable[[Path], None],
    closed: str,
) -> None:
    close_access(home / closed)
    code, said = clean_audit(monkeypatch)
    lines = [line for line in said if "Declared exception: Not checked: " in line]
    assert lines and all(str(home / closed) in line for line in lines), said
    assert code == 2 and any("trace failed" in line for line in said), said
    # What was not read is not called off either.
    if closed.endswith("matrix-admin.json"):
        assert not any("no route out" in line for line in said), said
    if "forge" in closed:
        assert not any("no outbound mirror is configured" in line for line in said), said


@pytest.mark.parametrize("closed", [".ragon/web", "gate/placement.json"])
def test_a_machine_without_systemd_says_what_it_may_not_read_too(
    home: Path,
    monkeypatch: pytest.MonkeyPatch,
    close_access: Callable[[Path], None],
    closed: str,
) -> None:
    close_access(home / closed)
    code, said = clean_audit(monkeypatch, systemd=False)
    assert code == 2 and any(str(home / closed) in line for line in said), said


def test_a_file_that_nothing_uses_does_not_spoil_the_audit(
    home: Path, monkeypatch: pytest.MonkeyPatch, close_access: Callable[[Path], None]
) -> None:
    """With its unit off a bridge sends nothing, whatever its closed file says."""
    monkeypatch.setattr(EgressAudit, "_unit_enabled", classmethod(lambda cls, unit, user: False))
    (home / ".ragon/web/phone-page").unlink()
    for name in (".ragon/chat", ".config/dreamference/forge", ".ragon/config.toml"):
        close_access(home / name)
    code, said = clean_audit(monkeypatch)
    assert code == 0 and not any("Not checked" in line for line in said), said


def test_a_file_that_cannot_be_followed_is_unread_and_a_missing_one_is_not(tmp_path):
    """What is not there says nothing; what is there and leads nowhere is not checked."""
    folder, plain, broken = tmp_path / "folder", tmp_path / "plain", tmp_path / "broken"
    folder.mkdir()
    plain.write_text("x", encoding="utf-8")
    broken.symlink_to(tmp_path / "gone")
    (tmp_path / "link").symlink_to(folder)
    absent = [folder / "a", tmp_path / "no" / "a", tmp_path / "link" / "a", plain]
    assert EgressAudit._first_unread(absent) is None
    for unread in (broken, broken / "a", plain / "a"):
        assert EgressAudit._first_unread([*absent, unread]) == unread
