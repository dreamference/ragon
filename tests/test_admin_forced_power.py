"""A forced reboot or shutdown while a job changes the node (ADMIN_UI RQ-30.2, §5.2, tracker #1233).

Without force the node refuses and names the job; with force the request goes through, and an update
it cuts off is undone when the node's service starts again. The update here is a real process with a
shell stand-in for `ragon`, killed after it replaced one of its two programs.
"""

from __future__ import annotations

import contextlib
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

import pytest

from dreamference.accounts.accounts_service import AccountsService
from dreamference.admin import update_power_actions
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.admin.update_power_actions import (
    UPDATE_PENDING_FILE,
    UPDATE_PREV_FILE,
    UPDATE_STATUS_FILE,
    AdminUpdatePowerActions,
)
from dreamference.node.node_identity import NodeIdentity

NODE = "11111111-1111-4111-8111-111111111111"
SECONDS = 30
REPO_ROOT = Path(__file__).resolve().parents[1]

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX processes and shell")


def run(action: str, inputs: dict[str, Any] | None = None) -> dict[str, Any]:
    request = {"action": action, "inputs": inputs or {}}
    return AdminRunner.run(request, platform="linux", airgapped=False)


@pytest.fixture
def node(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    home = tmp_path / "home"
    identity = home / ".config/dreamference/node-id"
    identity.parent.mkdir(parents=True)
    identity.write_text(NODE, encoding="utf-8")
    monkeypatch.setenv("HOME", str(home))
    monkeypatch.delenv("RAGON_ADMIN_JOB_ID", raising=False)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda _cls: NODE))
    for seam in ("RELEASE_CHECK", "UPDATE_RUNNER", "REMOTE_NODE_CALL"):
        monkeypatch.setattr(AdminUpdatePowerActions, seam, None)
    return home


@pytest.fixture
def power(node: Path, monkeypatch: pytest.MonkeyPatch) -> list[list[str]]:
    """The calls that reach the root helper."""
    calls: list[list[str]] = []

    def call(_node: str, args: list[str], _reason: str) -> tuple[bool, str]:
        calls.append(args)
        return True, "ok"

    monkeypatch.setattr(AdminUpdatePowerActions, "POWER_CALL", staticmethod(call))
    return calls


@pytest.fixture
def restarted(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    units: list[str] = []

    def restart(unit: str) -> tuple[bool, str]:
        units.append(unit)
        return True, ""

    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", staticmethod(restart))
    return units


# ---- the change lock -----------------------------------------------------------------------


@pytest.mark.parametrize(
    ("action", "verb"), [("node.reboot", "reboot"), ("node.shutdown", "poweroff")]
)
def test_force_passes_the_change_lock_of_a_running_job(
    power: list[list[str]], monkeypatch: pytest.MonkeyPatch, action: str, verb: str
) -> None:
    monkeypatch.setattr(AdminJobs, "unit_state", classmethod(lambda _cls, _job: "active"))
    AdminJobs.create(NODE, "models.fetch", {}, {"id": "u1", "username": "ana"})
    refused = run(action, {"name": NODE, "force": False})
    assert refused["ok"] is False and refused["refused"] == "busy"
    assert "ana is running models.fetch" in refused["summary"]
    assert power == []
    assert run("server.stop")["refused"] == "busy"

    assert run(action, {"name": NODE, "force": True})["ok"] is True
    assert power == [[verb, "--force"]]


def test_force_passes_while_another_change_holds_the_lock_file(power: list[list[str]]) -> None:
    with AdminJobs.change_lock() as held:
        assert held
        assert run("node.reboot", {"name": NODE, "force": False})["refused"] == "busy_now"
        assert run("node.reboot", {"name": NODE, "force": True})["ok"] is True
    assert power == [["reboot", "--force"]]


def test_without_force_a_reading_job_is_named_too(
    power: list[list[str]], monkeypatch: pytest.MonkeyPatch
) -> None:
    """A job that changes nothing does not hold the lock, but a reboot would still end it."""
    monkeypatch.setattr(AdminJobs, "unit_state", classmethod(lambda _cls, _job: "active"))
    AdminJobs.create(NODE, "diag.bundle", {}, {"id": "u1", "username": "ana"})
    refused = run("node.shutdown", {"name": NODE, "force": False})
    assert refused["ok"] is False and "diag.bundle" in refused["summary"]
    assert power == []


# ---- the update it cuts off ----------------------------------------------------------------

PROGRAMS = ("ragon", "codex-code-mode-host", "ragon-node-monitor")


def program(name: str, version: str, next_version: str = "0.9.12") -> str:
    """A stand-in: `ragon update` replaces the programs in order and stops after `ragon`.

    Like the real one it looks only at its own version to say it is current.
    """
    return f"""#!/bin/sh
if [ "$1" = update ]; then
    cd "$(dirname "$0")" || exit 1
    next_version=${{FIXTURE_NEXT_VERSION:-{next_version}}}
    [ '{version}' = "$next_version" ] && echo "Ragon $next_version is current." && exit 0
    sed "s/{version}/$next_version/" ragon > .new && chmod 755 .new && mv .new ragon
    touch "$HOME/half-done"
    case "${{FIXTURE_UPDATE_FAILURE:-}}" in
        timeout) exec sleep 30 ;;
        error) echo 'Fixture update failed.' >&2; exit 1 ;;
        missing-copy) mv .ragon.rollback "$HOME/missing-copy"; exit 1 ;;
    esac
    while [ -e "$HOME/hold" ]; do sleep 0.05; done
    for each in codex-code-mode-host ragon-node-monitor; do
        sed "s/{version}/$next_version/" "$each" > .new && chmod 755 .new && mv .new "$each"
    done
    exit 0
fi
echo '{name} {version}'
"""


@pytest.fixture
def programs(node: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    folder = node / ".local/bin"
    folder.mkdir(parents=True)
    for name in PROGRAMS:
        (folder / name).write_text(program(name, "0.9.11"), encoding="utf-8")
        (folder / name).chmod(0o755)
    # The start of each unit as systemd says it; no test asks the systemd of this machine.
    (folder / "systemctl").write_text(
        '#!/bin/sh\ncat "$HOME/units" 2>/dev/null\n', encoding="utf-8"
    )
    (folder / "systemctl").chmod(0o755)
    monkeypatch.setenv("PATH", f"{folder}:{os.environ['PATH']}")
    monkeypatch.setattr(
        AdminUpdatePowerActions, "_ragon_executable", staticmethod(lambda: str(folder / "ragon"))
    )
    return folder


def versions(folder: Path) -> list[str]:
    said = [subprocess.check_output([str(folder / name)], text=True) for name in PROGRAMS]
    return [line.split()[1] for line in said]


def status(home: Path) -> dict[str, Any]:
    path = home / ".local/share/dreamference/admin" / UPDATE_STATUS_FILE
    return json.loads(path.read_text(encoding="utf-8"))


def marker(home: Path) -> Path:
    return home / ".local/share/dreamference/admin" / UPDATE_PENDING_FILE


UPDATE = """
from dreamference.admin.update_power_actions import AdminUpdatePowerActions as Actions
import sys
Actions._ragon_executable = staticmethod(lambda: sys.argv[1])
Actions.update_run({})
"""


@pytest.fixture
def half_done(node: Path, programs: Path) -> Any:
    """`update.run` in a process of its own, held after it replaced `ragon` alone."""
    (node / "hold").touch()
    process = subprocess.Popen(
        [sys.executable, "-c", UPDATE, str(programs / "ragon")],
        cwd=REPO_ROOT,
        start_new_session=True,
    )
    end = time.monotonic() + SECONDS
    while not (node / "half-done").exists():
        assert process.poll() is None and time.monotonic() < end, "the update never got half-way"
        time.sleep(0.02)
    yield process
    (node / "hold").unlink(missing_ok=True)
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)
    process.wait()


def test_a_cut_off_update_is_undone_when_the_node_starts_again(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes], restarted: list[str]
) -> None:
    assert versions(programs) == ["0.9.12", "0.9.11", "0.9.11"]
    # It still runs: a service that starts meanwhile leaves it alone, also when only the action's
    # own process is gone and `ragon update` goes on.
    AccountsService.undo_cut_off_update()
    half_done.kill()
    half_done.wait()
    AccountsService.undo_cut_off_update()
    assert versions(programs) == ["0.9.12", "0.9.11", "0.9.11"] and marker(node).is_file()

    os.killpg(half_done.pid, signal.SIGKILL)  # the machine goes down
    end = time.monotonic() + SECONDS
    while marker(node).is_file() and time.monotonic() < end:
        AccountsService.undo_cut_off_update()
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"]
    assert status(node)["state"] == "failed" and status(node)["version"] == "0.9.11"
    assert "undone" in status(node)["detail"]
    assert "ragon-web.service" in restarted
    # Once: a later start has nothing to undo, and the next update runs to its end.
    restarted.clear()
    AccountsService.undo_cut_off_update()
    assert restarted == []
    (node / "hold").unlink()
    assert run("update.run")["fields"]["version"] == "0.9.12"
    assert versions(programs) == ["0.9.12", "0.9.12", "0.9.12"] and not marker(node).exists()


def test_the_next_update_undoes_a_cut_off_one_before_it_keeps_a_copy(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes]
) -> None:
    """Else it would keep the half-done programs as the version to go back to."""
    assert run("update.run")["ok"] is False  # the first one still runs
    os.killpg(half_done.pid, signal.SIGKILL)
    half_done.wait()
    (node / "hold").unlink()
    end = time.monotonic() + SECONDS
    while run("update.run")["ok"] is not True:
        assert time.monotonic() < end
    assert versions(programs) == ["0.9.12", "0.9.12", "0.9.12"]
    assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"]


def test_a_rollback_after_a_cut_off_update_goes_back_one_version_only(
    node: Path, programs: Path, restarted: list[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    updated(programs)

    def half(binary: str) -> tuple[bool, str]:
        Path(binary).write_text(program("ragon", "0.9.13"), encoding="utf-8")
        raise CutOff

    with monkeypatch.context() as patch:
        patch.setattr(AdminUpdatePowerActions, "UPDATE_RUNNER", staticmethod(half))
        with pytest.raises(CutOff):
            AdminUpdatePowerActions.update_run({})
    assert versions(programs) == ["0.9.13", "0.9.12", "0.9.12"]
    for expected in ("0.9.12", "0.9.11"):
        assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
        assert versions(programs) == [expected] * 3


class CutOff(BaseException):
    """The process ends here: nothing after it runs."""


def cut_off(*_args: object) -> tuple[bool, str]:
    raise CutOff


def updated(folder: Path) -> None:
    """One finished update, 0.9.11 to 0.9.12, so 0.9.11 is the version to go back to."""
    assert run("update.run")["fields"]["version"] == "0.9.12"
    assert versions(folder) == ["0.9.12", "0.9.12", "0.9.12"]


@pytest.mark.parametrize("replaced", ["ragon", "codex-code-mode-host", "ragon-glm53-pair"])
def test_local_rollback_refuses_stale_backup_after_external_update(
    programs: Path, replaced: str
) -> None:
    updated(programs)
    (programs / replaced).write_text(program(replaced, "0.9.13"), encoding="utf-8")
    installed = {name: (programs / name).read_bytes() for name in {*PROGRAMS, replaced}}

    answer = run("update.rollback", {"nodes": [NODE]})

    assert answer["ok"] is False, answer
    assert {name: (programs / name).read_bytes() for name in installed} == installed


def test_local_rollback_can_only_be_used_once(programs: Path) -> None:
    updated(programs)
    assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
    assert versions(programs) == ["0.9.11"] * 3

    answer = run("update.rollback", {"nodes": [NODE]})

    assert answer["ok"] is False, answer
    assert versions(programs) == ["0.9.11"] * 3


@pytest.mark.parametrize("where", ["_stash_current_binary", "_invoke_ragon_update"])
def test_cut_off_before_anything_changed_keeps_the_older_way_back(
    node: Path, programs: Path, restarted: list[str], monkeypatch: pytest.MonkeyPatch, where: str
) -> None:
    updated(programs)
    with monkeypatch.context() as patch:
        patch.setattr(AdminUpdatePowerActions, where, cut_off)
        with pytest.raises(CutOff):
            AdminUpdatePowerActions.update_run({})
    AccountsService.undo_cut_off_update()
    assert versions(programs) == ["0.9.12", "0.9.12", "0.9.12"]
    assert restarted == [] and not marker(node).exists()
    assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"]
    assert not list(programs.glob(".*.keep"))


def test_an_update_that_changes_nothing_keeps_every_program_of_the_older_version(
    programs: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    updated(programs)
    monkeypatch.setattr(
        AdminUpdatePowerActions, "UPDATE_RUNNER", staticmethod(lambda _b: (True, "Current."))
    )
    assert run("update.run")["ok"] is True
    assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"]


def test_update_run_allows_a_slow_download(programs: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    launch = subprocess.run

    def download(argv: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        if argv == [str(programs / "ragon"), "update"] and kwargs["timeout"] <= 121:
            raise subprocess.TimeoutExpired(argv, kwargs["timeout"])
        return launch(argv, **kwargs)

    monkeypatch.setattr(subprocess, "run", download)
    assert run("update.run")["ok"] is True
    assert versions(programs) == ["0.9.12"] * len(PROGRAMS)


@pytest.mark.parametrize(
    ("failure", "message"),
    [("timeout", "Ragon update timed out."), ("error", "Fixture update failed.")],
)
def test_failed_update_restores_programs_and_keeps_older_rollback(
    node: Path, programs: Path, monkeypatch: pytest.MonkeyPatch, failure: str, message: str
) -> None:
    updated(programs)
    (node / "half-done").unlink()
    monkeypatch.setenv("FIXTURE_NEXT_VERSION", "0.9.13")
    monkeypatch.setenv("FIXTURE_UPDATE_FAILURE", failure)
    monkeypatch.setattr(update_power_actions, "CLI_TIMEOUT_S", 2)

    answer = run("update.run")

    assert (node / "half-done").is_file()
    assert answer["ok"] is False
    assert versions(programs) == ["0.9.12"] * len(PROGRAMS)
    assert message in answer["summary"] and "undone" in answer["summary"]
    assert answer["fields"] == {}
    assert status(node)["state"] == "failed"
    assert status(node)["detail"] == answer["summary"]
    assert status(node)["version"] == "0.9.12"
    assert not marker(node).exists()
    assert run("update.rollback", {"nodes": [NODE]})["ok"] is True
    assert versions(programs) == ["0.9.11"] * len(PROGRAMS)


def started(home: Path, **ago: float) -> None:
    """Writes when each unit started, in seconds before now; a unit without a time never did."""
    now = time.monotonic()
    blocks = [
        f"Id={name.replace('_', '-')}.service\nExecMainStartTimestampMonotonic="
        f"{int((now - seconds) * 1e6)}\n"
        for name, seconds in ago.items()
    ]
    blocks.append("Id=ragon-chat.service\nExecMainStartTimestampMonotonic=0\n")
    (home / "units").write_text("\n".join(blocks), encoding="utf-8")


@pytest.mark.parametrize("cut_off", [False, True])
def test_a_service_that_started_during_an_undone_update_starts_again(
    node: Path,
    programs: Path,
    restarted: list[str],
    monkeypatch: pytest.MonkeyPatch,
    request: pytest.FixtureRequest,
    cut_off: bool,
) -> None:
    """#1305: it kept running the new program, while the status named the old version."""
    if cut_off:
        process = request.getfixturevalue("half_done")
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        # The web page runs since before the update, the monitor since after it was cut off.
        started(node, ragon_web=3600, ragon_node_monitor=0)
        (node / "hold").unlink()
        end = time.monotonic() + SECONDS
        while run("update.run")["summary"].startswith("An update is running"):
            assert time.monotonic() < end
    else:
        started(node, ragon_web=3600, ragon_node_monitor=-1)
        monkeypatch.setenv("FIXTURE_UPDATE_FAILURE", "error")
        assert "undone" in run("update.run")["summary"]
        assert versions(programs) == ["0.9.11"] * len(PROGRAMS)
    # Only that one: the others still run the program that is back.
    assert restarted == ["ragon-node-monitor.service"]


@pytest.mark.skipif(sys.platform != "linux", reason="systemd user units")
def test_undone_update_reports_a_service_that_did_not_restart(
    node: Path, programs: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", None)
    monkeypatch.setenv("FIXTURE_UPDATE_FAILURE", "error")
    started(node, ragon_web=-1)
    launch = subprocess.run
    restarted = []

    def systemctl(argv: list[str], **kwargs: Any) -> subprocess.CompletedProcess[Any]:
        if argv[0] != "systemctl":
            return launch(argv, **kwargs)
        if argv[2] == "show":
            if "ExecMainStartTimestampMonotonic" in argv[3]:
                return subprocess.CompletedProcess(argv, 0, (node / "units").read_text())
            state, pid = ("failed", 0) if restarted else ("active", 123)
            return subprocess.CompletedProcess(argv, 0, f"ActiveState={state}\nMainPID={pid}\n")
        if "try-restart" in argv:
            restarted.extend(argv[argv.index("try-restart") + 1 :])
            return subprocess.CompletedProcess(argv, 1)
        pytest.fail(f"Unexpected systemctl arguments: {argv}")

    monkeypatch.setattr(subprocess, "run", systemctl)
    answer = run("update.run")

    if restarted != ["ragon-web.service"] or versions(programs) != ["0.9.11"] * len(PROGRAMS):
        pytest.fail(f"The fixture must undo the update and attempt the restart: {answer!r}")
    if status(node)["detail"] != answer["summary"]:
        pytest.fail("The update reply and status must agree")
    assert "systemctl --user restart ragon-web.service" in answer["summary"]


NOT_SETTLED = pytest.mark.xfail(
    strict=True, raises=AssertionError, reason="bug #7000: a restarted unit is looked at only once"
)


class RestartedUnits:
    """A systemd whose units are real processes: `runs` is the first unit's program after the restart.

    `settle` stands in for the wait and lets happen what `then` names to the first unit's process.
    """

    UNITS = ("ragon-web.service", "ragon-chat.service")

    def __init__(self, folder: Path, runs: str, then: str) -> None:
        self.folder, self.runs, self.then = folder, runs, then
        self.processes: dict[str, subprocess.Popen[bytes]] = {}
        self.every: list[subprocess.Popen[bytes]] = []
        self.waits: list[float] = []
        self.sleep = time.sleep
        shell = Path("/bin/sh").read_bytes()
        for count, name in enumerate(("ragon", "sh", "other")):
            (folder / name).write_bytes(shell + b"\0" * count)
            (folder / name).chmod(0o755)

    def start(self, unit: str, name: str) -> None:
        script = 'read _; exec "$0" -c "read _"' if name == "sh" else "read _"
        self.processes[unit] = subprocess.Popen(
            [self.folder / name, "-c", script, self.folder / "ragon"], stdin=subprocess.PIPE
        )
        self.every.append(self.processes[unit])

    def systemctl(self, argv: list[str], **_kwargs: Any) -> subprocess.CompletedProcess[str]:
        unit = argv[-1]
        if "try-restart" in argv:
            self.start(unit, self.runs if unit == self.UNITS[0] else "ragon")
            return subprocess.CompletedProcess(argv, 0, "")
        process = self.processes.get(unit)
        state, pid = "active", 1
        if process is not None:
            state, pid = ("active", process.pid) if process.poll() is None else ("failed", 0)
        said = f"LoadState=loaded\nActiveState={state}\nMainPID={pid}\n"
        return subprocess.CompletedProcess(argv, 0, said)

    def settle(self, seconds: float) -> None:
        self.waits.append(seconds)
        process = self.processes[self.UNITS[0]]
        if self.then == "execs":
            assert process.stdin is not None
            process.stdin.write(b"\n")
            process.stdin.flush()
            end = time.monotonic() + SECONDS
            while Path(f"/proc/{process.pid}/exe").resolve() != self.folder / "ragon":
                if time.monotonic() > end:
                    pytest.fail("The stand-in did not execute the program")
                self.sleep(0.01)
        elif self.then:
            process.kill()
            process.wait()
            if self.then == "starts-again":
                self.start(self.UNITS[0], "ragon")

    def stop(self) -> None:
        for process in self.every:
            process.kill()
            process.communicate()


@pytest.mark.skipif(sys.platform != "linux", reason="reads /proc")
@pytest.mark.parametrize(
    ("runs", "then", "named"),
    [
        pytest.param("ragon", "", False, id="healthy"),
        pytest.param("other", "", True, id="another-program"),
        pytest.param("ragon", "dies", True, id="dies-later", marks=NOT_SETTLED),
        pytest.param("ragon", "starts-again", True, id="another-process-later", marks=NOT_SETTLED),
        pytest.param("sh", "execs", False, id="not-yet-executed", marks=NOT_SETTLED),
    ],
)
def test_a_restarted_service_counts_only_when_the_same_process_stays_up(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, runs: str, then: str, named: bool
) -> None:
    """#7000: systemd calls a simple service started at its fork, so one that ends at once is too."""
    systemd = RestartedUnits(tmp_path, runs, then)
    monkeypatch.setattr(AdminUpdatePowerActions, "SERVICE_RESTART", None)
    try:
        with monkeypatch.context() as patch:
            patch.setattr(subprocess, "run", systemd.systemctl)
            patch.setattr(time, "sleep", systemd.settle)
            outstanding = AdminUpdatePowerActions._restart_program_units(
                systemd.UNITS, tmp_path / "ragon"
            )
    finally:
        systemd.stop()

    assert outstanding == (["ragon-web.service"] if named else [])
    if then:
        assert systemd.waits == [3.0], "one wait for all units"


def test_failed_update_with_unavailable_copy_leaves_recovery_pending(
    node: Path, programs: Path, restarted: list[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("FIXTURE_UPDATE_FAILURE", "missing-copy")

    answer = run("update.run")

    assert answer["ok"] is False and "not undone yet" in answer["summary"]
    assert status(node)["version"] == "0.9.12"
    assert status(node)["detail"] == answer["summary"]
    assert marker(node).is_file()
    again = run("update.run")["summary"]
    assert "not undone yet" in again and "Install Ragon again on this node" in again
    (node / "missing-copy").rename(programs / ".ragon.rollback")
    AccountsService.undo_cut_off_update()
    assert versions(programs) == ["0.9.11"] * len(PROGRAMS)
    assert restarted and not marker(node).exists()


def test_an_undo_that_a_later_try_can_still_do_does_not_ask_to_install_again(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes], restarted: list[str]
) -> None:
    """The copies are all there. A mark without a time is undone too."""
    os.killpg(half_done.pid, signal.SIGKILL)
    half_done.wait()
    mark = json.loads(marker(node).read_text(encoding="utf-8"))
    del mark["at"]
    marker(node).write_text(json.dumps(mark), encoding="utf-8")
    programs.chmod(0o555)
    try:
        summary = run("update.run")["summary"]
    finally:
        programs.chmod(0o755)
    assert "not undone yet" in summary and "Install Ragon again" not in summary
    started(node, ragon_web=3600)
    (node / "hold").unlink()
    assert run("update.run")["ok"] is True  # it undoes the old update, then does its own
    assert restarted == [] and not marker(node).exists()


@pytest.mark.parametrize("lost", ["ragon", "codex-code-mode-host"])
def test_no_update_starts_without_a_copy_to_go_back_to(
    node: Path, programs: Path, monkeypatch: pytest.MonkeyPatch, lost: str
) -> None:
    import dreamference.admin.update_power_actions as module

    copy = module.shutil.copy2

    def full(source: Path, target: Path) -> Any:
        if Path(source).name == lost:
            raise OSError("no space left")
        return copy(source, target)

    monkeypatch.setattr(module.shutil, "copy2", full)
    answer = run("update.run")
    assert answer["ok"] is False and "Nothing was changed" in answer["summary"]
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"] and not marker(node).exists()


def test_an_undo_that_fails_is_tried_again_at_the_next_start(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes], restarted: list[str]
) -> None:
    os.killpg(half_done.pid, signal.SIGKILL)
    half_done.wait()
    kept = programs / ".codex-code-mode-host.rollback"
    kept.rename(node / "away")
    end = time.monotonic() + SECONDS
    said = None
    while said is None and time.monotonic() < end:
        said = AdminUpdatePowerActions.undo_cut_off_update()
    assert said is not None and "not undone yet" in said and marker(node).is_file()
    # Until then no update starts: it would keep the half-done programs as its copy.
    (node / "hold").unlink()
    assert "not undone yet" in run("update.run")["summary"]
    assert "not undone yet" in run("update.rollback", {"nodes": [NODE]})["summary"]
    assert (programs / ".ragon.rollback").read_text().count("0.9.11")
    (node / "away").rename(kept)
    AccountsService.undo_cut_off_update()
    assert versions(programs) == ["0.9.11", "0.9.11", "0.9.11"] and not marker(node).exists()


def test_a_rollback_that_only_half_undoes_a_cut_off_update_says_programs_changed(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes], restarted: list[str]
) -> None:
    """Bug #2853: the rollback itself is the first to put `ragon` back, then a sibling's copy is gone."""
    os.killpg(half_done.pid, signal.SIGKILL)
    half_done.wait()
    (programs / ".codex-code-mode-host.rollback").rename(node / "away")
    assert versions(programs)[0] == "0.9.12"
    answer = AdminUpdatePowerActions.update_rollback({"nodes": [NODE]})
    assert answer["ok"] is False and "not undone yet" in answer["summary"]
    assert versions(programs)[0] == "0.9.11" and marker(node).is_file()
    assert answer["fields"]["stoppedOn"] == NODE
    assert answer["fields"]["changed"] is True


@pytest.mark.parametrize("record", [None, "{half", "{}", '{"binaryPath": "/", "backupPath": 7}'])
@pytest.mark.parametrize("by", ["start", "update"])
def test_a_cut_off_update_whose_record_is_lost_says_so_and_holds_nothing_up(
    node: Path, programs: Path, half_done: subprocess.Popen[bytes], record: str | None, by: str
) -> None:
    os.killpg(half_done.pid, signal.SIGKILL)
    half_done.wait()
    kept = marker(node).with_name(UPDATE_PREV_FILE)
    kept.unlink()
    if record is not None:
        kept.write_text(record, encoding="utf-8")
    (node / "hold").unlink()
    end = time.monotonic() + SECONDS
    said = ""
    while marker(node).is_file() and time.monotonic() < end:
        if by == "start":
            AccountsService.undo_cut_off_update()
        else:
            answer = run("update.run")
            said = answer["summary"]
            assert answer["ok"] is False
    assert not marker(node).exists()
    assert status(node)["state"] == "failed"
    assert "Install Ragon again" in status(node)["detail"]
    assert by == "start" or said == status(node)["detail"]
    # The programs stay as they are, and the message is given once.
    assert versions(programs) == ["0.9.12", "0.9.11", "0.9.11"]
    assert run("update.run")["ok"] is True


@pytest.mark.parametrize("error", [OSError("disk"), ValueError("a bug")])
def test_the_gates_service_undoes_it_before_it_serves(
    node: Path, monkeypatch: pytest.MonkeyPatch, error: Exception
) -> None:
    """A primary's and a secondary's; it serves also when the undo itself fails."""
    order: list[str] = []

    def undo(_cls: type) -> str:
        order.append("undo")
        raise error

    def server(_cls: type, _oauth: object, _port: int) -> Any:
        order.append("server")
        raise CutOff

    monkeypatch.setattr(AdminUpdatePowerActions, "undo_cut_off_update", classmethod(undo))
    monkeypatch.setattr(
        AccountsService, "build_secondary", classmethod(lambda _cls, _url: object())
    )
    monkeypatch.setattr(AccountsService, "server", classmethod(server))
    with pytest.raises(CutOff):
        AccountsService.main(["--secondary"])
    assert order == ["undo", "server"]
