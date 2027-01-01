"""Exercise the Linux node installer, launcher migration and Admin binary rollback together."""

from __future__ import annotations

import contextlib
import hashlib
import io
import json
import os
import shutil
import signal
import ssl
import subprocess
import sys
import threading
import zipfile
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

import pytest

from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_power_actions import (
    GITHUB_RELEASES_API,
    UPDATE_PREV_FILE,
    AdminUpdatePowerActions,
)
from dreamference.night_shift import NightShiftAutomations, NightShiftRecurring
from dreamference.night_shift.night_shift_migrate import UPDATE_MIGRATION_DONE
from dreamference.node.node_identity import NodeIdentity
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.runner import codex_branded_builder
from tests import test_release_install as release
from tests.test_night_shift_migrate import _install_legacy_timer, _live_scheduler_standin
from tests.test_release_install import release_keys  # noqa: F401 - installer fixture

LAUNCHER_ENV: Final = "RAGON_LINUX_UPDATE_BIN"
LATEST_PATH: Final = "/repos/dreamference/ragon/releases/latest"
INSTALL_OPTIONS: Final = (
    "--role",
    "node",
    "--no-advertise",
    "--no-host-setup",
    "--no-model",
    "--no-app",
)


def _node_bundle(folder: Path, version: str) -> Path:
    """Supply synthetic release artifacts with the production Admin console entry point."""
    assets = release.binaries(signed=False, node_fit=True)
    metadata_dir = f"dreamference-{version}.dist-info"
    wheel = io.BytesIO()
    with zipfile.ZipFile(wheel, "w") as archive:
        archive.writestr(
            f"{metadata_dir}/METADATA",
            f"Metadata-Version: 2.1\nName: dreamference\nVersion: {version}\n",
        )
        archive.writestr(
            f"{metadata_dir}/WHEEL",
            "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        )
        archive.writestr(
            f"{metadata_dir}/entry_points.txt",
            "[console_scripts]\nragon-admin = dreamference.cli:main\n",
        )
        archive.writestr(f"{metadata_dir}/RECORD", "\n".join(f"{p},," for p in archive.namelist()))
    assets[f"dreamference-{version}-py3-none-any.whl"] = wheel.getvalue()
    (folder / "wheelhouse").mkdir(parents=True)
    (folder / "VERSION").write_text(f"v{version}\n", encoding="utf-8")
    for name, body in release.sign(assets).items():
        (folder / name).write_bytes(body)
    return folder


@contextmanager
def _release_proxy(monkeypatch: pytest.MonkeyPatch) -> Iterator[list[str]]:
    """Answer only the launcher's latest-release HTTPS request from a loopback fixture."""
    host = urlsplit(GITHUB_RELEASES_API).hostname
    assert host
    assert RemoteCertificateAuthority.ensure(host)
    leaf = RemoteCertificateAuthority.issue("release-fixture", [host])
    assert leaf is not None
    cert, key = leaf
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    paths: list[str] = []
    invalid_stamps: list[str] = []

    class ReleaseHandler(BaseHTTPRequestHandler):
        timeout = 10

        def do_CONNECT(self) -> None:
            if self.path != f"{host}:443":
                self.send_error(403)
                return
            self.send_response(200)
            self.end_headers()
            with tls.wrap_socket(self.connection, server_side=True) as tunnel:
                ReleaseHandler(tunnel, self.client_address, self.server)

        def do_GET(self) -> None:
            paths.append(self.path)
            if self.path != LATEST_PATH or "Authorization" in self.headers:
                self.send_error(403)
                return
            # The updater's User-Agent uses the compile-time stamp. The CLI's --version
            # can also show a Cargo version for a source build.
            agent = self.headers.get("User-Agent", "")
            major = agent.removeprefix("ragon/").partition(".")[0]
            if not agent.startswith("ragon/") or not major.isascii() or not major.isdecimal():
                invalid_stamps.append(agent)
                self.send_error(400)
                return
            # Stay within the same major, including x.0.0 and its release candidates.
            # This synthetic tag is older, so the updater can proceed without release assets.
            body = json.dumps(
                {"tag_name": f"v{major}.0.0-0", "draft": False, "prerelease": False}
            ).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, _format: str, *args: object) -> None:
            pass

    with ThreadingHTTPServer(("localhost", 0), ReleaseHandler) as server:
        worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        try:
            proxy = f"http://localhost:{server.server_port}"
            for variable in (
                "http_proxy",
                "https_proxy",
                "all_proxy",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
            ):
                monkeypatch.setenv(variable, proxy)
            for variable in (
                "GH_TOKEN",
                "GITHUB_TOKEN",
                "NO_PROXY",
                "no_proxy",
                "RAGON_RELEASE_REPO",
            ):
                monkeypatch.delenv(variable, raising=False)
            monkeypatch.setenv("SSL_CERT_FILE", str(RemoteCertificateAuthority.ca_certificate()))
            yield paths
        finally:
            server.shutdown()
            worker.join(timeout=5)
            if invalid_stamps:
                pytest.fail(
                    f"{LAUNCHER_ENV} must be built with RAGON_VERSION set. "
                    f"The updater sent {invalid_stamps[0]!r}."
                )


def _run_admin(action: str) -> dict[str, Any]:
    return AdminRunner.run({"action": action, "inputs": {}}, platform="linux", airgapped=False)


class _OfflineRelease:
    url = "http://localhost:1"


def _installer_environment(
    tmp_path: Path, home: Path, monkeypatch: pytest.MonkeyPatch
) -> dict[str, str]:
    real_bin = tmp_path / "real-bin"
    real_bin.mkdir()
    (real_bin / "python3").symlink_to(sys.executable)

    env = {
        "PATH": f"{real_bin}:{home / 'fakebin'}:/usr/bin:/bin",
        "PYTHONNOUSERSITE": "1",
    }
    fake_bin = home / "fakebin"
    fake_bin.mkdir()
    systemctl = fake_bin / "systemctl"
    systemctl.write_text(
        '#!/bin/sh\n[ "$1" = --user ] || exit 99\ncase "$2" in\n'
        '  show) [ "$3" = "--property=MainPID,UnitFileState" ] '
        '&& [ "$4" = "ragon-automations.service" ] && [ -n "${FIXTURE_SCHEDULER_PID:-}" ] '
        "|| exit 99;\n"
        '        printf "MainPID=%s\\nUnitFileState=enabled\\n" "$FIXTURE_SCHEDULER_PID";;\n'
        "  is-enabled) echo enabled;;\n"
        "  disable|enable|daemon-reload) :;;\n"
        "  *) exit 99;;\nesac\n",
        encoding="utf-8",
    )
    systemctl.chmod(0o755)
    systemd_run = fake_bin / "systemd-run"
    systemd_run.write_text(
        '#!/bin/sh\n[ "$*" = "--user --wait --pipe --quiet --collect -- bwrap --ro-bind / / --unshare-net true" ]\n',
        encoding="utf-8",
    )
    systemd_run.chmod(0o755)
    monkeypatch.delenv("PYTHONPATH", raising=False)
    monkeypatch.setenv("PYTHONNOUSERSITE", "1")
    monkeypatch.setenv("PATH", env["PATH"])
    return env


def _install_node(home: Path, bundle: Path, env: dict[str, str]) -> None:
    result = release.run_install(
        home, _OfflineRelease(), "--from", str(bundle), *INSTALL_OPTIONS, env_extra=env
    )
    assert result.returncode == 0, result.stdout + result.stderr


def _venv_version(venv: Path) -> str:
    probe = "from importlib.metadata import version; import sys; print(sys.prefix, version('dreamference'))"
    return subprocess.check_output([venv / "bin/python", "-I", "-c", probe], text=True).strip()


def _add_ci_imports(venv: Path) -> None:
    # The wheel carries the actual entry point. Add checkout code and dependencies after the
    # installed wheel on sys.path, so importlib.metadata observes the node venv's own version.
    site = subprocess.check_output(
        [venv / "bin/python", "-c", "import sysconfig; print(sysconfig.get_path('purelib'))"],
        text=True,
    ).strip()
    (Path(site) / "fixture-imports.pth").write_text(
        "\n".join(str(Path(p).resolve()) for p in sys.path if p) + "\n", encoding="utf-8"
    )


def _digest(path: Path) -> str:
    with path.open("rb") as binary:
        return hashlib.file_digest(binary, "sha256").hexdigest()


def _check_migration_and_undo(
    admin: Path, codex_home: Path, timer: Path, recurring: Path, template_id: str
) -> None:
    completed = codex_home / "night" / UPDATE_MIGRATION_DONE
    original = recurring.read_bytes()
    failed_migration = _run_admin("update.run")
    assert failed_migration["ok"], failed_migration
    assert "Night Shift migration did not complete" in failed_migration["summary"]
    assert timer.is_file()
    assert recurring.read_bytes() == original

    with _live_scheduler_standin(codex_home), pytest.MonkeyPatch.context() as scheduler_env:
        scheduler_env.setenv("FIXTURE_SCHEDULER_PID", str(os.getpid()))
        updated = _run_admin("update.run")
        assert updated["ok"], updated
        assert not timer.exists()
        assert completed.is_file()
        assert not recurring.exists()
        assert NightShiftAutomations.read_automation(codex_home, template_id) is not None

        undone = subprocess.run(
            [admin, "night", "migrate", "--undo"],
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
        )
        assert undone.returncode == 0, undone.stdout + undone.stderr
        assert _run_admin("update.run")["ok"]
        assert timer.is_file()
        assert recurring.read_bytes() == original
        assert completed.read_text() == "undo\n"


def _rollback_node(node_id: str, binary: Path) -> None:
    actions = AdminUpdatePowerActions
    installed = actions._installed_digests(binary)
    refused = _run_admin("update.rollback")
    assert refused["ok"] is False, refused
    mismatch = "The stored rollback backup does not match the installed programs."
    assert mismatch in refused["summary"]
    assert actions._installed_digests(binary) == installed

    # Model the completed Admin update receipt for the successful rollback case.
    kept = actions._read_state_json(UPDATE_PREV_FILE)
    actions._write_state_json(UPDATE_PREV_FILE, {**kept, "installedDigests": installed})
    rolled = _run_admin("update.rollback")
    assert rolled["ok"], rolled
    assert rolled["fields"]["items"][0]["id"] == node_id


@pytest.mark.skipif(sys.platform != "linux", reason="Linux node installer and Night Shift timer")
def test_linux_node_update_migrates_from_the_installed_venv_and_can_roll_back(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Migrate via real ragon update, restore the previous launcher, and respect Night Shift undo."""
    launcher = os.environ.get(LAUNCHER_ENV)
    if launcher is None:
        pytest.skip(f"pass {LAUNCHER_ENV} from the Linux launcher build")
    assert Path(launcher).is_file()
    home = tmp_path / "home"
    home.mkdir()
    monkeypatch.setenv("HOME", str(home))
    codex_home = home / ".ragon"
    monkeypatch.setenv("CODEX_HOME", str(codex_home))
    install_dir = home / ".local/share/dreamference/ragon"
    monkeypatch.setattr(codex_branded_builder, "INSTALL_DIR", str(install_dir))
    node_id = NodeIdentity.ensure()
    env = _installer_environment(tmp_path, home, monkeypatch)
    old_bundle = _node_bundle(tmp_path / "old", "9.9.8")
    _install_node(home, old_bundle, env)
    venv = home / ".local/share/dreamference/venv"
    admin = home / ".local/bin/ragon-admin"
    assert admin.resolve() == venv / "bin/ragon-admin"
    _add_ci_imports(venv)
    assert _venv_version(venv) == f"{venv} 9.9.8"
    binary = install_dir / "bin/ragon"
    shutil.copy2(launcher, binary)
    old_binary_version = subprocess.check_output([binary, "--version"], text=True).strip()
    old_launcher = _digest(binary)
    sibling = binary.with_name("codex-code-mode-host")
    sibling.write_text("#!/bin/sh\necho previous code mode host\n", encoding="utf-8")
    old_sibling = _digest(sibling)
    night = codex_home / "night"
    repo = tmp_path / "repo"
    repo.mkdir()
    template = NightShiftRecurring.add(night, repo, "Fixture Night Shift", "every", 3)
    recurring = night / "recurring" / f"{template['id']}.json"
    timer = _install_legacy_timer(home / ".config/systemd/user")

    with monkeypatch.context() as proxy_env, _release_proxy(proxy_env) as requests:
        _check_migration_and_undo(admin, codex_home, timer, recurring, template["id"])
        assert requests == [LATEST_PATH] * 3

    _install_node(home, _node_bundle(tmp_path / "new", "9.9.9"), env)
    assert _venv_version(venv) == f"{venv} 9.9.9"
    assert subprocess.check_output([binary, "--version"], text=True).strip() != old_binary_version
    assert _digest(sibling) != old_sibling
    _rollback_node(node_id, binary)
    assert subprocess.check_output([binary, "--version"], text=True).strip() == old_binary_version
    assert _digest(binary) == old_launcher
    assert _digest(sibling) == old_sibling
    assert _venv_version(venv) == f"{venv} 9.9.9"

    # Admin rolls back the binaries. The release installer also supports restoring the wheel.
    _install_node(home, old_bundle, env)
    assert _venv_version(venv) == f"{venv} 9.9.8"
    assert timer.is_file()
    assert (night / UPDATE_MIGRATION_DONE).read_text() == "undo\n"


# A user's systemd over real processes: a folder with each unit's state, process and program. It notes at
# every call whether the lock of the installed programs is held.
SYSTEMCTL: Final = """#!/bin/sh
state='{state}'
for unit; do :; done
at="$state/$unit"
[ ! -e "$state/no-bus" ] || {{ echo 'Failed to connect to bus' >&2; exit 1; }}
locked() {{ if flock -n '{lock}' true 2>/dev/null; then echo free; else echo held; fi >> "$state/locks"; }}
case "$*" in
    "--user show "*)
        locked
        if [ -e "$at.garbled" ]; then echo nonsense; exit 0; fi
        pid="$(cat "$at.pid" 2>/dev/null || echo 0)"
        # One that ends right after each start has another process at every look.
        if [ -e "$at.broken" ] && [ -e "$at.again" ]; then "$0" --user start "$unit"; fi
        case "$*" in *--value*) echo "$pid"; exit 0 ;; esac
        echo LoadState=loaded; echo "MainPID=$pid"
        echo "ActiveState=$(cat "$at.active" 2>/dev/null || echo inactive)"
        program="$(cat "$at.program")"
        echo "ExecStart={{ path=$program ; argv[]=$program ; ignore_errors=no ; }}" ;;
    "--user start "*)
        kill "$(cat "$at.pid" 2>/dev/null)" 2>/dev/null
        mkdir -p "$at.home"
        HOME="$at.home" CODEX_HOME="$at.home/.ragon" "$(cat "$at.program")" $(cat "$state/arguments") \\
            < /dev/null > "$at.log" 2>&1 7>&- &
        echo $! > "$at.pid"; echo $! >> "$state/started"; echo active > "$at.active" ;;
    "--user try-restart "*)
        locked
        echo "$unit" >> "$state/restarted"; : > "$at.again"
        if [ -e "$at.user-stops" ]; then
            kill "$(cat "$at.pid")"; echo 0 > "$at.pid"; echo inactive > "$at.active"
        elif [ -e "$at.fails" ]; then
            kill "$(cat "$at.pid")"; echo 0 > "$at.pid"; echo failed > "$at.active"; exit 1
        else "$0" --user start "$unit"; fi ;;
    "--user is-enabled "*) echo enabled ;;
    *) exit 1 ;;
esac
exit 0
"""


class UserUnits:
    """Real processes as the user's services, with a stand-in `systemctl` in `bin_dir`."""

    def __init__(self, state: Path, bin_dir: Path, home: Path) -> None:
        self.state = state
        state.mkdir(parents=True)
        (state / "arguments").write_text("3600", encoding="utf-8")
        self.units = home / ".config/systemd/user"
        self.units.mkdir(parents=True, exist_ok=True)
        self.programs = home / ".local/share/dreamference/ragon/bin"
        self.programs.mkdir(parents=True, exist_ok=True)
        self.systemctl = bin_dir / "systemctl"
        self.systemctl.write_text(
            SYSTEMCTL.format(state=state, lock=self.programs / ".install.lock"), encoding="utf-8"
        )
        self.systemctl.chmod(0o755)

    def add(self, unit: str, program: Path | None = None, *, start: bool = True) -> None:
        """A unit of `program` (the installed ragon), which runs from now on with `start`."""
        (self.units / unit).write_text("[Service]\n", encoding="utf-8")
        self.mark(unit, "program", str(program or self.programs / "ragon"))
        if start:
            self.start(unit)

    def start(self, unit: str) -> None:
        """What the stand-in does for `start`; a test itself never calls a `systemctl`."""
        home = self.state / f"{unit}.home"
        home.mkdir(exist_ok=True)
        program = (self.state / f"{unit}.program").read_text(encoding="utf-8")
        with (self.state / f"{unit}.log").open("wb") as log:
            process = subprocess.Popen(
                [program, *self.lines("arguments")],
                stdin=subprocess.DEVNULL,
                stdout=log,
                stderr=log,
                env={**os.environ, "HOME": str(home), "CODEX_HOME": str(home / ".ragon")},
            )
        self.mark(unit, "pid", str(process.pid))
        self.mark(unit, "active", "active")
        with (self.state / "started").open("a", encoding="utf-8") as started:
            started.write(f"{process.pid}\n")

    def mark(self, unit: str, what: str, text: str = "") -> None:
        (self.state / f"{unit}.{what}").write_text(text, encoding="utf-8")

    def lines(self, name: str) -> list[str]:
        file = self.state / name
        return file.read_text(encoding="utf-8").split() if file.is_file() else []

    def restarted(self) -> list[str]:
        return self.lines("restarted")

    def runs_installed(self, unit: str) -> bool:
        """Whether the unit's live process runs the bytes of the installed ragon."""
        pid = (self.state / f"{unit}.pid").read_text(encoding="utf-8").strip()
        return _digest(Path(f"/proc/{pid}/exe")) == _digest(self.programs / "ragon")

    def forget_old(self) -> None:
        """The replaced program loses its last name, as after a real swap."""
        (self.programs / "ragon.before").unlink()

    def end(self) -> None:
        for pid in self.lines("started"):
            with contextlib.suppress(ProcessLookupError):
                os.kill(int(pid), signal.SIGKILL)


WEB, CHAT, SYNC = "ragon-web.service", "ragon-chat.service", "ragon-sync.service"


def program_bytes(version: str) -> bytes:
    """A real program that runs for as many seconds as it is told, another one per version."""
    sleep = shutil.which("sleep")
    assert sleep
    return Path(sleep).resolve().read_bytes() + version.encode()


def _place(path: Path, body: bytes) -> None:
    path.write_bytes(body)
    path.chmod(0o755)


@pytest.fixture
def updated_units(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[UserUnits]:
    """A current launcher installed over an old program, which the web server and the chat bridge run.

    The old program still has a name, and the sync agent runs the new one.
    """
    launcher = os.environ.get(LAUNCHER_ENV)
    if launcher is None:
        pytest.skip(f"pass {LAUNCHER_ENV} from the Linux launcher build")
    home = tmp_path / "home"
    fake_bin = home / "fakebin"
    fake_bin.mkdir(parents=True)
    units = UserUnits(tmp_path / "units", fake_bin, home)
    binary = units.programs / "ragon"
    _place(binary, program_bytes("old"))
    try:
        for unit in (WEB, CHAT):
            units.add(unit)
        binary.rename(units.programs / "ragon.before")
        # Several hundred megabytes: a link, where the folders are on one disk.
        try:
            os.link(launcher, binary)
        except OSError:
            shutil.copy2(launcher, binary)
        # From here on a start runs the launcher's own web server, each in a home of its own.
        (units.state / "arguments").write_text("web serve --port 0", encoding="utf-8")
        units.add(SYNC)
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.setenv("CODEX_HOME", str(home / ".ragon"))
        monkeypatch.setenv("PATH", f"{fake_bin}:/usr/bin:/bin")
        for variable in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
            monkeypatch.delenv(variable, raising=False)
        yield units
    finally:
        units.end()


def _ragon_update(
    units: UserUnits, monkeypatch: pytest.MonkeyPatch
) -> subprocess.CompletedProcess[str]:
    with monkeypatch.context() as proxy_env, _release_proxy(proxy_env):
        return subprocess.run(
            [units.programs / "ragon", "update"],
            capture_output=True,
            text=True,
            timeout=90,
            check=False,
        )


def test_ragon_update_restarts_the_services_that_run_an_old_program(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch
) -> None:
    update = _ragon_update(updated_units, monkeypatch)
    assert updated_units.restarted() == [WEB, CHAT], update.stdout + update.stderr
    assert update.returncode == 0, update.stderr
    assert "An answer being written there right now stops" in update.stdout
    assert f"✅ Started again on the new programs: {WEB} {CHAT}" in update.stdout
    assert all(updated_units.runs_installed(unit) for unit in (WEB, CHAT, SYNC))


def test_ragon_update_keeps_other_updaters_out_until_the_services_are_checked(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A second updater can neither restart them too nor swap the programs under the check."""
    updated_units.forget_old()
    update = _ragon_update(updated_units, monkeypatch)
    assert updated_units.restarted() == [WEB, CHAT], update.stdout + update.stderr
    assert set(updated_units.lines("locks")) == {"held"}
    again = _ragon_update(updated_units, monkeypatch)
    assert updated_units.restarted() == [WEB, CHAT], again.stdout + again.stderr


@pytest.mark.parametrize("fault", ["fails", "broken"])
def test_an_update_with_a_service_that_stays_down_is_installed_and_names_the_command(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch, fault: str
) -> None:
    """Exit 0: Admin undoes an update that fails. Its summary is the last line of what was said."""
    updated_units.forget_old()
    updated_units.mark(CHAT, fault)
    update = _ragon_update(updated_units, monkeypatch)
    assert update.returncode == 0, update.stdout + update.stderr
    assert f"✅ Started again on the new programs: {WEB}\n" in update.stdout
    last = update.stderr.strip().splitlines()[-1]
    assert f"did not start again on it: {CHAT}." in last
    assert f"`systemctl --user restart {CHAT}`" in last


def test_admin_keeps_an_update_whose_service_stays_down(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The real `ragon update` under Admin's `update.run`."""
    updated_units.forget_old()
    updated_units.mark(CHAT, "fails")
    monkeypatch.setattr(codex_branded_builder, "INSTALL_DIR", str(updated_units.programs.parent))
    NodeIdentity.ensure()
    with monkeypatch.context() as proxy_env, _release_proxy(proxy_env):
        answer = _run_admin("update.run")
    assert answer["ok"] is True, answer
    assert f"`systemctl --user restart {CHAT}`" in answer["summary"]
    # Nothing was undone, and the page still offers the restart of the bridges.
    assert "undone" not in answer["summary"]
    assert "bridges" in answer["fields"]["restartNeeded"]
    assert updated_units.runs_installed(WEB)


def test_ragon_update_leaves_a_service_that_is_stopped_meanwhile(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch
) -> None:
    updated_units.forget_old()
    updated_units.mark(CHAT, "user-stops")
    update = _ragon_update(updated_units, monkeypatch)
    assert update.returncode == 0, update.stdout + update.stderr
    assert "did not start again" not in update.stdout + update.stderr
    assert f"Stopped meanwhile and left so: {CHAT}." in update.stdout


@pytest.mark.parametrize("fault", ["no-bus", "garbled", "no-process"])
def test_ragon_update_names_the_command_when_it_cannot_look(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch, fault: str
) -> None:
    if fault == "no-bus":
        (updated_units.state / "no-bus").touch()
        unknown = f"{WEB} {CHAT} {SYNC}"
    else:
        unknown = WEB
        if fault == "garbled":
            updated_units.mark(WEB, "garbled")
        else:
            updated_units.mark(WEB, "pid", "4194305\n")  # no process has so high a number
    update = _ragon_update(updated_units, monkeypatch)
    assert update.returncode == 0, update.stdout + update.stderr
    assert f"`systemctl --user try-restart {unknown}`" in update.stderr
    assert WEB not in updated_units.restarted()


@pytest.mark.parametrize(
    ("unit", "arguments"),
    [(WEB, "web serve --lan --port 8088"), (CHAT, "chat serve"), (SYNC, "sync agent")],
)
def test_ragon_update_names_a_service_of_another_copy(
    updated_units: UserUnits, monkeypatch: pytest.MonkeyPatch, unit: str, arguments: str
) -> None:
    """The recovery advice preserves the active unit's arguments and custom directives."""
    other = updated_units.programs / "ragon.before"
    if unit == SYNC:
        (updated_units.state / "arguments").write_text("3600", encoding="utf-8")
        updated_units.add(SYNC, other)
        (updated_units.state / "arguments").write_text("web serve --port 0", encoding="utf-8")
    else:
        updated_units.mark(unit, "program", str(other))
    fragment = updated_units.units / unit
    original = f"[Service]\nExecStart={other} {arguments}\nMemoryMax=1G\n"
    fragment.write_text(original, encoding="utf-8")

    update = _ragon_update(updated_units, monkeypatch)

    assert update.returncode == 0, update.stdout + update.stderr
    assert unit not in updated_units.restarted(), update.stdout + update.stderr
    assert f"{unit} runs {other}" in update.stdout, update.stdout + update.stderr
    assert f"`systemctl --user cat {unit}`" in update.stdout
    assert f"{updated_units.programs}/ragon" in update.stdout
    assert "keeping its arguments" in update.stdout
    assert f"`systemctl --user restart {unit}`" in update.stdout
    assert all(
        f"`{updated_units.programs}/ragon {command}`" not in update.stdout
        for command in ("web start", "chat start", "sync enable")
    )
    assert fragment.read_text(encoding="utf-8") == original
