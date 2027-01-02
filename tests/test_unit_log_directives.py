"""Every service unit Ragon writes carries the logging directives of LOGGING §3.3."""

import re
import sys
from datetime import UTC, datetime
from pathlib import Path

import pytest

from dreamference.accounts.accounts_home import AccountsHome
from dreamference.accounts.accounts_service import AccountsService
from dreamference.admin.backups import SERVICE_UNIT, AdminBackups
from dreamference.chat.matrix_homeserver import MatrixHomeserver
from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.forge.forge_service import ForgeService
from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
from dreamference.node.certificate_run_timer import UNITS as CERTIFICATE_RUN_UNITS
from dreamference.node.cluster_certificate_timer import ClusterCertificateTimer
from dreamference.node.cluster_door_setup import ClusterDoorSetup
from dreamference.node.node_monitor_service import NodeMonitorService
from dreamference.node.node_pool_timer import NodePoolTimer
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_public_certificate import RemotePublicCertificate
from dreamference.remote.remote_tunnel import RemoteTunnel

ROOT = Path(__file__).resolve().parents[1]
COMPONENTS = [
    line.strip()
    for line in (ROOT / "ragon-rs/vectors/logging/components.txt")
    .read_text(encoding="utf-8")
    .splitlines()
    if line.strip() and not line.startswith("#")
]
RUST_UNIT_FILES = {
    "ragon-rs/automations-sched/src/service.rs": "automations",
    "ragon-rs/monitor/src/units.rs": "monitor",
    # ragon-relay.service for the remote access box (a Linux host the node deploys to over ssh),
    # rendered by a Windows node without Python; the Rust port of RemoteBox.relay_unit, so the same
    # directives are checked here as on the Python unit above.
    "ragon-rs/remote-node/src/box_deploy.rs": "relay",
    "ragon-rs/signal/src/unit.rs": "signal",
    "ragon-rs/sync/src/cli.rs": "sync",
    "ragon-rs/watchdog/src/service.rs": "primary-watchdog",
    # The boot job that finishes or undoes an interrupted update (ragon-rescue is the launcher's helper).
    "ragon-rs/update-rollback/src/boot.rs": "launcher",
    "ragon-rs/web/src/cli.rs": "web",
    "ragon-rs/chat/src/cli.rs": "chat",
}

# The one file that READS a service unit someone else wrote and writes none, with why, and the
# exact code lines (comments aside) that may name `ExecStart=` outside its `#[cfg(test)]` modules.
# Any other production line naming `ExecStart=` there, before or after the test module, fails
# test_no_other_rust_or_python_file_writes_a_service_unit like any unlisted writer.
RUST_UNIT_READERS = {
    "ragon-rs/src/remote_join.rs": (
        "reads netbird.service, which NetBird's own installer writes, to tell which program the "
        "registered NetBird service runs (ragon repairs and starts only its own client); writes no unit",
        (
            'unit.lines().find_map(|line| line.trim().strip_prefix("ExecStart=").and_then(program_of))',
        ),
    ),
    "ragon-rs/watchdog/src/linux.rs": (
        "reads the port of the running web server from what systemctl shows of its unit; writes no unit",
        ('.filter_map(|line| line.strip_prefix("ExecStart="));',),
    ),
    "ragon-rs/src/uninstall_units.rs": (
        "reads which program a user's unit starts, to stop only the units of the install that is "
        "removed; writes no unit",
        (
            "let mut programs = text.lines().filter_map(|line| "
            'line.trim().strip_prefix("ExecStart=")).filter(|value| !value.is_empty()).peekable();',
        ),
    ),
}
# The one file that writes a DROP-IN over a unit that exists already: it changes only which program
# starts, so the unit under it keeps its own directives. With why, and the exact code lines.
RUST_UNIT_DROP_INS = {
    "ragon-rs/update-rollback/src/units.rs": (
        "puts the version that the update record names in front of a unit's own start command",
        (
            r'''"{HEAD}[Service]\nExecStart=\nExecStart={prefix}{rescue} --start={label} -- {command}\n"''',
        ),
    ),
}
# The files that LOOK for the relay unit of a setup before the rename (#7184), one in each language.
# With why, and the one line that may name `ExecStart=`: the start command the unit must have.
FORMER_UNIT_READERS = dict.fromkeys(
    ("dreamference/remote/remote_former_relay.py", "ragon-rs/remote-node/src/former_relay.rs"),
    (
        "compares a unit of the box with the one that setup wrote; writes no unit",
        ("ExecStart=/opt/@/netbird-relay",),
    ),
)
# Files whose test module alone writes such units, as fixtures: no production line may name `ExecStart=`.
RUST_UNIT_FIXTURES = {"ragon-rs/src/uninstall.rs"}
# A top-level `#[cfg(test)] mod name {` up to its closing `}` in column 0 (rustfmt's layout). A
# raw string inside the module with a lone `}` line would end it early: the fixtures after it then
# count as production code and the guard fails loudly, never quietly.
_RUST_TEST_MODULE = re.compile(r"^#\[cfg\(test\)\]\nmod \w+ \{\n.*?^\}$", re.M | re.S)


def _production_code_lines(source: str) -> list[str]:
    """Return the non-comment lines naming `ExecStart=` outside the `#[cfg(test)]` modules."""
    code = _RUST_TEST_MODULE.sub("", source)
    lines = [line.strip() for line in code.splitlines() if "ExecStart=" in line]
    return [line for line in lines if not line.startswith("//")]


def _unlisted_writers(sources: dict[Path, str], writers: set[Path]) -> set[Path]:
    """Return the files naming `ExecStart=` that are neither a listed writer nor the exact reader."""
    unlisted = set()
    for path, text in sources.items():
        if "ExecStart=" not in text or path in writers:
            continue
        if path.as_posix() in RUST_UNIT_FIXTURES and not _production_code_lines(text):
            continue
        readers = RUST_UNIT_READERS | RUST_UNIT_DROP_INS | FORMER_UNIT_READERS
        reader = readers.get(path.as_posix())
        if reader is not None and _production_code_lines(text) == list(reader[1]):
            continue
        unlisted.add(path)
    return unlisted


def _python_units() -> dict[str, str]:
    units: dict[str, str] = {}
    units["night"] = NightShiftScheduler.render_units("01:00-07:00", "/usr/bin/ragon-admin")[1]
    units["monitor"] = NodeMonitorService.unit_text()
    units["accounts"] = AccountsService.unit_text()
    units["account-web"] = AccountsHome.unit_text(
        {
            "id": "a1b2c3d4",
            "unix_user": "ragon-acct-a1b2c3d4",
            "home": "/var/lib/ragon-accounts/a1b2c3d4",
            "codex_home": "/var/lib/ragon-accounts/a1b2c3d4/.ragon",
            "install": "/opt/x",
            "port": "3110",
        }
    )
    units["tunnel"] = RemoteTunnel.render_unit("remote.example.org")
    units["relay"] = RemoteBox.relay_unit("remote.example.org")
    units["matrix-tls"] = MatrixHomeserver.tls_unit("100.64.0.1", "/c.pem", "/k.pem")
    for name, text in (
        list(ForgeService.units().items())
        + list(RemoteControlPlane.proxy_units().items())
        + list(RemotePublicCertificate.timer_units().items())
        + list(MatrixHomeserver.proxy_units("127.0.0.1:1").items())
        + list(CERTIFICATE_RUN_UNITS.items())
        + list(ClusterCertificateTimer.units().items())
        + list(ClusterDoorSetup.units("owner").items())
        + list(NodePoolTimer.units().items())
    ):
        units[name] = text
    return units


def _check(name: str, text: str) -> None:
    sections = re.split(r"^\[Service\]\n", text, flags=re.MULTILINE)
    if len(sections) == 1:
        return  # a socket, timer or path unit has no process to log
    for body in sections[1:]:
        body = body.split("\n[", 1)[0]
        ident = re.search(r"^SyslogIdentifier=ragon-([a-z][a-z0-9-]*)$", body, re.MULTILINE)
        assert ident, f"{name}: no SyslogIdentifier"
        component = ident.group(1)
        assert component in COMPONENTS, f"{name}: {component} is not in components.txt"
        for line in (
            r"EnvironmentFile=-(%h/\.config|/etc)/dreamference/log\.env",
            f"LogExtraFields=RAGON_COMPONENT={component}",
            "LogRateLimitIntervalSec=30s",
            "LogRateLimitBurst=20000",
        ):
            assert re.search(f"^{line}$", body, re.MULTILINE), f"{name}: missing {line}"


def test_every_python_unit_text_carries_the_log_directives(monkeypatch):
    monkeypatch.setattr(sys, "executable", "/usr/bin/python3")  # a unit never names a Windows path
    units = _python_units()
    assert len(units) >= 10
    serviced = 0
    for name, text in units.items():
        _check(name, text)
        serviced += "[Service]" in text
    assert serviced >= 8


def test_scheduled_admin_backup_unit_carries_the_log_directives():
    _, service = AdminBackups.render_timer_units(
        "day", "02:30", datetime(2026, 12, 5, 2, 30, tzinfo=UTC), "/usr/bin/python3"
    )
    _check(SERVICE_UNIT, service)
    assert "SyslogIdentifier=ragon-admin" in service.splitlines()
    assert "LimitCORE=0" in service.splitlines()


def test_inject_replaces_an_old_identifier_and_leaves_other_units_alone():
    text = "[Service]\nSyslogIdentifier=old\nExecStart=/x\n"
    out = UnitLogDirectives.inject(text, "forge")
    assert "old" not in out and out.count("SyslogIdentifier=") == 1
    assert (
        UnitLogDirectives.inject("[Timer]\nOnCalendar=daily\n", "forge")
        == "[Timer]\nOnCalendar=daily\n"
    )


def test_the_box_relay_unit_is_the_only_remote_node_unit_writer():
    """box_deploy.rs is listed for the box's relay unit alone; no other remote-node source writes one."""
    writers = sorted(
        f.relative_to(ROOT).as_posix()
        for f in (ROOT / "ragon-rs/remote-node/src").rglob("*.rs")
        if "ExecStart=" in f.read_text(errors="ignore", encoding="utf-8")
        and f.relative_to(ROOT).as_posix() not in FORMER_UNIT_READERS
    )
    assert writers == ["ragon-rs/remote-node/src/box_deploy.rs"], writers
    assert RUST_UNIT_FILES[writers[0]] == "relay"
    source = (ROOT / writers[0]).read_text(encoding="utf-8")
    assert source.count("[Service]") == 1, "one unit: the relay's"


@pytest.mark.parametrize("path,component", sorted(RUST_UNIT_FILES.items()))
def test_every_rust_unit_template_carries_the_log_directives(path, component):
    source = (ROOT / path).read_text(encoding="utf-8")
    assert component in COMPONENTS
    for needle in (
        f"SyslogIdentifier=ragon-{component}",
        "EnvironmentFile=-",
        f"LogExtraFields=RAGON_COMPONENT={component}",
        "LogRateLimitIntervalSec=30s",
        "LogRateLimitBurst=20000",
    ):
        assert needle in source, f"{path}: {needle}"


def test_no_other_rust_or_python_file_writes_a_service_unit():
    known = {Path(p) for p in RUST_UNIT_FILES}
    sources = {}
    for base in ("ragon-rs", "dreamference"):
        for f in (ROOT / base).rglob("*"):
            if f.suffix not in (".rs", ".py") or "target" in f.parts or "tests" in f.parts:
                continue
            sources[f.relative_to(ROOT)] = f.read_text(errors="ignore", encoding="utf-8")
    python_known = {
        Path(f"dreamference/{p}.py")
        for p in (
            "remote/remote_tunnel",
            "remote/remote_box",
            "remote/remote_control_plane",
            "remote/remote_public_certificate",
            "remote/remote_public_web_timer",
            "remote/remote_public_web_tunnel",
            "night_shift/night_shift_scheduler",
            "node/certificate_run_timer",
            "node/cluster_certificate_timer",
            "node/cluster_door_setup",
            "node/node_pool_timer",
            "node/node_monitor_service",
            "node/gate_web_service",
            "forge/forge_service",
            "chat/matrix_homeserver",
            "accounts/accounts_home",
            "accounts/accounts_service",
            "admin/backups",
            "admin/cloud_actions",
            "vllm_server/model_gate",
            "vllm_server/host_root_helper",
            "vllm_server/network_retry_forever",
            "vllm_server/psi_guard_unit",
        )
    }
    unlisted = _unlisted_writers(sources, known | python_known)
    assert not unlisted, unlisted


@pytest.mark.parametrize("path,reader", sorted(RUST_UNIT_READERS.items()))
def test_the_unit_reader_names_execstart_only_to_parse_it(path, reader):
    """The reader's production code names `ExecStart=` only in its listed parse lines."""
    reason, lines = reader
    assert reason.strip()
    assert lines, f"{path}: list the parse lines"
    for line in lines:
        assert 'strip_prefix("ExecStart=")' in line, f"{path}: {line}"
    found = _production_code_lines((ROOT / path).read_text(encoding="utf-8"))
    assert found == list(lines), f"{path}: production lines naming ExecStart= changed: {found}"


@pytest.mark.parametrize("path,drop_in", sorted(RUST_UNIT_DROP_INS.items()))
def test_the_drop_in_only_replaces_the_start_command(path, drop_in):
    """It clears the unit's `ExecStart=`, sets its own, and touches no log directive."""
    reason, lines = drop_in
    source = (ROOT / path).read_text(encoding="utf-8")
    assert reason.strip()
    assert _production_code_lines(source) == list(lines)
    assert all(r"[Service]\nExecStart=\nExecStart=" in line for line in lines)
    assert not re.search("SyslogIdentifier=|LogExtraFields=|LogRateLimit", source)


@pytest.mark.parametrize("path", sorted(FORMER_UNIT_READERS))
def test_the_look_for_a_former_relay_may_name_its_start_command_only(path):
    """One more unit line in the file, or the whole file as a writer, fails the guard."""
    text = (ROOT / path).read_text(encoding="utf-8")
    assert _unlisted_writers({Path(path): text}, set()) == set()
    more = text + "\nExecStart=/opt/other/netbird-relay\n"
    assert _unlisted_writers({Path(path): more}, set()) == {Path(path)}


def test_a_new_unlisted_writer_still_fails():
    """A unit writer fails the guard in a new file and anywhere in the reader outside its tests."""
    reader = Path(next(iter(RUST_UNIT_READERS)))
    text = (ROOT / reader).read_text(encoding="utf-8")
    module = _RUST_TEST_MODULE.search(text)
    assert module, f"{reader}: no #[cfg(test)] module found"
    writer = (
        '\nfn unit_text() -> &\'static str {\n    "[Service]\\nExecStart=/usr/bin/x run\\n"\n}\n'
    )
    fixture = '\n    fn more() {\n        let _ = "[Service]\\nExecStart=/x\\n";\n    }\n'
    before = text[: module.start()] + writer + text[module.start() :]
    after = text[: module.end()] + "\n" + writer + text[module.end() :]
    inside = text[: module.end() - 1] + fixture + text[module.end() - 1 :]
    new_file = Path("ragon-rs/src/new_writer.rs")
    cases = {reader: text}
    assert _unlisted_writers(cases, set()) == set()
    assert _unlisted_writers({reader: inside}, set()) == set()
    assert _unlisted_writers({reader: before}, set()) == {reader}
    assert _unlisted_writers({reader: after}, set()) == {reader}
    assert _unlisted_writers({new_file: writer}, set()) == {new_file}
    assert _unlisted_writers({new_file: writer}, {new_file}) == set()


def test_the_root_helpers_bridge_unit_carries_the_log_directives():
    from dreamference.vllm_server.host_root_helper import BRIDGE_UNIT_TEXT

    _check("ragon-signal@.service (host root helper)", BRIDGE_UNIT_TEXT)


def test_the_network_watchdog_unit_carries_the_log_directives():
    from dreamference.vllm_server.network_retry_forever import SERVICE_TEXT

    _check("ragon-net-watchdog.service", SERVICE_TEXT)
