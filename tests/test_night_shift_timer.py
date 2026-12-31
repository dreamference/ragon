"""The Night Shift timer: what `enable` warns about, whether systemd lingers, and what `status` says.

Unit tests replace systemctl and loginctl under a throwaway HOME. The `night_systemd_container`
tests below run a real unprivileged `systemd --user` manager inside an isolated `--network none`
Docker container (`RAGON_NIGHT_SYSTEMD_CONTAINER_TESTS=1`).
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import secrets
import shutil
import struct
import subprocess
import sys
import tarfile
import time
from collections.abc import Iterator
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path
from typing import Final

import pytest
from conftest import (
    CHECKOUT,
    NIGHT_SYSTEMD_CONTAINER_ENV,
    REQUIRE_NIGHT_SYSTEMD_CONTAINER_ENV,
    THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL,
    THROWAWAY_NIGHT_SYSTEMD_PREFIX,
    NightSystemdFixtureLease,
    register_night_systemd_fixture,
)

from dreamference.night_shift import NightShiftAutomations, NightShiftScheduler
from dreamference.night_shift.night_shift_queue import NightShiftQueue

REPO_ROOT: Final[Path] = Path(CHECKOUT).resolve()
CONTAINER_USER: Final[str] = "tester"
CONTAINER_HOME: Final[str] = "/home/user"
DOCKER_TIMEOUT_S: Final[int] = 30
EXEC_TIMEOUT_S: Final[int] = 30
TIMER_FIRE_TIMEOUT_S: Final[float] = 40.0
TIMER_POLL_S: Final[float] = 0.2
ADMIN: Final[str] = f"{CONTAINER_HOME}/.local/bin/ragon-admin"


def _systemctl(monkeypatch, stdout: str = "") -> list:
    commands: list = []

    def systemctl(args):
        commands.append(args)
        return subprocess.CompletedProcess(args, 0, stdout, "")

    monkeypatch.setattr(NightShiftScheduler, "systemctl", staticmethod(systemctl))
    return commands


def test_enable_without_lingering_warns_that_the_timer_needs_a_login(monkeypatch, capsys):
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: False))
    # Night Shift is still enabled: the warning says how to make it fire after logout.
    assert NightShiftScheduler.enable("01:30-06:15")
    out = capsys.readouterr().out
    assert "Automation scheduler is not running" in out
    assert "Lingering is off" in out and "sudo loginctl enable-linger" in out
    codex_home = NightShiftAutomations.codex_home()
    assert (codex_home / "automations" / "night-shift" / "automation.toml").is_file()


def test_lingering_is_on_only_when_loginctl_says_yes(monkeypatch):
    answers = iter(["yes\n", "no\n", ""])
    seen = []

    def loginctl(args, **kwargs):
        seen.append(args)
        return subprocess.CompletedProcess(args, 0, next(answers), "")

    monkeypatch.setattr(subprocess, "run", loginctl)
    assert [NightShiftScheduler.lingering() for _ in range(3)] == [True, False, False]
    assert all(args[:2] == ["loginctl", "show-user"] for args in seen)


def test_lingering_is_off_when_loginctl_cannot_answer(monkeypatch):
    for error in (FileNotFoundError("loginctl"), subprocess.TimeoutExpired("loginctl", 10)):

        def loginctl(args, error=error, **kwargs):
            raise error

        monkeypatch.setattr(subprocess, "run", loginctl)
        assert NightShiftScheduler.lingering() is False


def test_status_shows_the_next_run_a_run_in_progress_and_each_repositorys_queue(monkeypatch):
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    assert NightShiftScheduler.enable("01:30-06:15")
    codex_home = NightShiftAutomations.codex_home()
    due_ms = int(datetime(2020, 10, 30, 1, 30, tzinfo=UTC).timestamp() * 1000)
    (codex_home / "ragon-automations" / "scheduler.json").write_text(
        json.dumps({"last_tick_ms": due_ms - 1000, "next_due_ms": {"night-shift": due_ms}}),
        encoding="utf-8",
    )
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: True))
    tasks = [
        {"repo": "/src/app", "status": "queued"},
        {"repo": "/src/app", "status": "done"},
        {"repo": "/src/app", "status": "queued"},
        {"repo": "/src/lib", "status": "failed"},
        {},
    ]
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: tasks))
    assert NightShiftScheduler.status().splitlines() == [
        "Timer: enabled, window 01:30-06:15",
        "Next: Fri 2020-10-30 01:30:00 UTC",
        "A night run is in progress.",
        "/src/app: 1 done, 2 queued",
        "/src/lib: 1 failed",
        "?: 1 ?",
    ]


def test_status_without_a_timer_says_how_to_enable_it_and_that_the_queue_is_empty(monkeypatch):
    commands = _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: False))
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: []))
    assert NightShiftScheduler.status().splitlines() == [
        "Timer: not enabled (ragon-admin night enable --window 01:00-07:00)",
        "Queue: empty",
    ]
    # Without a timer there is no next run to ask systemd for.
    assert commands == []


def _systemd_binary_path() -> Path | None:
    for candidate in (Path("/usr/lib/systemd/systemd"), Path("/lib/systemd/systemd")):
        if candidate.is_file():
            return candidate
    return None


def _night_systemd_missing_binary() -> str | None:
    if sys.platform != "linux":
        return "throwaway Linux user-systemd container requires Linux"
    missing_tool = next(
        (
            tool
            for tool in ("docker", "systemctl", "dbus-daemon", "setpriv")
            if not shutil.which(tool)
        ),
        None,
    )
    if missing_tool is not None:
        return f"{missing_tool} is not installed"
    if _systemd_binary_path() is None:
        return "/usr/lib/systemd/systemd is not installed"
    if not Path("/sys/fs/cgroup/cgroup.controllers").is_file():
        return "cgroup v2 unified hierarchy is required"
    return None


def night_systemd_container_gate() -> tuple[bool, str | None]:
    """Checks opt-in and host prerequisites; skips without probing Docker when opt-in is unset."""
    required = os.environ.get(REQUIRE_NIGHT_SYSTEMD_CONTAINER_ENV) == "1"
    enabled = os.environ.get(NIGHT_SYSTEMD_CONTAINER_ENV)
    if enabled == "0":
        reason = (
            f"{REQUIRE_NIGHT_SYSTEMD_CONTAINER_ENV}=1 conflicts with {NIGHT_SYSTEMD_CONTAINER_ENV}=0"
            if required
            else f"{NIGHT_SYSTEMD_CONTAINER_ENV}=0"
        )
        return required, reason
    if enabled != "1" and not required:
        return False, f"set {NIGHT_SYSTEMD_CONTAINER_ENV}=1 to run the user-systemd container"
    return required, _night_systemd_missing_binary()


def enforce_night_systemd_container_gate() -> None:
    required, reason = night_systemd_container_gate()
    if reason is not None:
        if required:
            pytest.fail(reason)
        pytest.skip(reason)


def build_tzif2(offset_seconds: int, abbr: str = "SYN") -> bytes:
    """Builds a minimal RFC 8536 TZif v2 file for a fixed UTC offset."""
    abbr_b = abbr.encode("ascii") + b"\x00"
    ttinfo = struct.pack(">iBB", offset_seconds, 0, 0)

    def block(magic: bytes) -> bytes:
        hdr = struct.pack(">4sc15s6I", magic, b"2", b"\x00" * 15, 0, 0, 0, 0, 1, len(abbr_b))
        return hdr + ttinfo + abbr_b

    sign = "-" if offset_seconds >= 0 else "+"
    abs_off = abs(offset_seconds)
    hours, rem = divmod(abs_off, 3600)
    minutes, seconds = divmod(rem, 60)
    footer = f"\n{abbr}{sign}{hours:02d}:{minutes:02d}:{seconds:02d}\n".encode("ascii")
    return block(b"TZif") + block(b"TZif") + footer


def tz_offset_for_local_clock(
    now_utc: datetime, target_hour: int, target_minute: int, lead_seconds: int = 3
) -> int:
    """Computes a UTC offset (in [-43200, 43200]) so local wall time hits HH:MM:00 in `lead_seconds`."""
    cur_sec = now_utc.hour * 3600 + now_utc.minute * 60 + now_utc.second
    desired_sec = (target_hour * 3600 + target_minute * 60 - lead_seconds) % 86400
    offset = (desired_sec - cur_sec) % 86400
    if offset > 43200:
        offset -= 86400
    return offset


def _tar_add_symlink(tf: tarfile.TarFile, name: str, target: str) -> None:
    ti = tarfile.TarInfo(name=name)
    ti.type = tarfile.SYMTYPE
    ti.linkname = target
    tf.addfile(ti)


def _tar_add_dir(
    tf: tarfile.TarFile, name: str, *, mode: int = 0o755, uid: int = 0, gid: int = 0
) -> None:
    ti = tarfile.TarInfo(name=name)
    ti.type = tarfile.DIRTYPE
    ti.mode = mode
    ti.uid = uid
    ti.gid = gid
    tf.addfile(ti)


def _tar_add_bytes(
    tf: tarfile.TarFile,
    name: str,
    payload: bytes,
    *,
    mode: int = 0o644,
    uid: int = 0,
    gid: int = 0,
) -> None:
    ti = tarfile.TarInfo(name=name)
    ti.size = len(payload)
    ti.mode = mode
    ti.uid = uid
    ti.gid = gid
    tf.addfile(ti, io.BytesIO(payload))


def _build_systemd_rootfs(
    *, uid: int, gid: int, tz_bytes: bytes, admin_script: str, systemd_bin: Path
) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w") as tf:
        for top in ("bin", "lib", "lib64", "sbin"):
            host_top = Path(f"/{top}")
            if host_top.is_symlink():
                _tar_add_symlink(tf, top, f"usr/{top}")
            elif host_top.is_dir():
                _tar_add_dir(tf, top)
        for folder, mode in (
            ("usr", 0o755),
            ("etc", 0o755),
            ("etc/systemd", 0o755),
            ("etc/systemd/user", 0o755),
            ("etc/systemd/user/ragon-night.timer.d", 0o755),
            ("run", 0o755),
            ("run/systemd", 0o755),
            ("run/systemd/system", 0o755),
            ("run/user", 0o755),
            ("tmp", 0o1777),
            ("home", 0o755),
            ("proc", 0o755),
            ("sys", 0o755),
            ("dev", 0o755),
            ("work", 0o755),
        ):
            _tar_add_dir(tf, folder, mode=mode)
        _tar_add_dir(tf, f"run/user/{uid}", mode=0o700, uid=uid, gid=gid)
        _tar_add_dir(tf, "home/user", mode=0o755, uid=uid, gid=gid)
        _tar_add_dir(tf, "home/user/.local", mode=0o755, uid=uid, gid=gid)
        _tar_add_dir(tf, "home/user/.local/bin", mode=0o755, uid=uid, gid=gid)
        passwd = (
            f"root:x:0:0:root:/root:/bin/sh\n"
            f"{CONTAINER_USER}:x:{uid}:{gid}:{CONTAINER_USER}:{CONTAINER_HOME}:/bin/sh\n"
        ).encode()
        group = f"root:x:0:\n{CONTAINER_USER}:x:{gid}:\n".encode()
        _tar_add_bytes(tf, "etc/passwd", passwd)
        _tar_add_bytes(tf, "etc/group", group)
        _tar_add_bytes(tf, "etc/machine-id", b"0123456789abcdef0123456789abcdef\n")
        _tar_add_bytes(tf, "etc/localtime", tz_bytes)
        # System-level timer accuracy drop-in so OnCalendar fires promptly instead of batching up to 60s,
        # leaving ~/.config/systemd/user/ragon-night.timer byte-for-byte as NightShiftScheduler writes it.
        _tar_add_bytes(
            tf,
            "etc/systemd/user/ragon-night.timer.d/accuracy.conf",
            b"[Timer]\nAccuracySec=50ms\n",
        )
        _tar_add_bytes(
            tf,
            "etc/container-init.sh",
            _container_init_script(uid, gid).encode(),
            mode=0o755,
        )
        _tar_add_bytes(
            tf,
            "etc/container-user.sh",
            _container_user_script(uid, gid).encode(),
            mode=0o755,
        )
        _tar_add_bytes(
            tf,
            "etc/container-systemd.sh",
            _container_systemd_script(uid, systemd_bin).encode(),
            mode=0o755,
        )
        _tar_add_bytes(
            tf,
            "home/user/.local/bin/ragon-admin",
            admin_script.encode(),
            mode=0o755,
            uid=uid,
            gid=gid,
        )
    return buf.getvalue()


def _system_ro_mounts() -> tuple[str, ...]:
    mounted: list[Path] = [Path("/usr")]
    specs: list[str] = ["/usr:/usr:ro"]
    for top in ("bin", "sbin", "lib", "lib64"):
        host_top = Path(f"/{top}")
        if host_top.is_dir() and not host_top.is_symlink():
            mounted.append(host_top)
            specs.append(f"/{top}:/{top}:ro")
    for extra in (Path("/etc/dbus-1"), Path("/etc/alternatives")):
        if extra.is_dir():
            specs.append(f"{extra}:{extra}:ro")
    candidates = {
        REPO_ROOT,
        Path(sys.prefix),
        Path(sys.prefix).resolve(),
        Path(sys.base_prefix),
        Path(sys.base_prefix).resolve(),
        Path(sys.executable).parent.parent,
        Path(sys.executable).resolve().parent.parent,
    }
    for folder in sorted(
        (item for item in candidates if item.is_dir() and not item.is_symlink()),
        key=lambda item: len(item.parts),
    ):
        if folder == Path("/") or any(folder.is_relative_to(parent) for parent in mounted):
            continue
        mounted.append(folder)
        specs.append(f"{folder}:{folder}:ro")
    return tuple(specs)


def _docker_object_not_found(stderr: str) -> bool:
    lowered = stderr.lower()
    return any(
        token in lowered for token in ("no such container", "no such image", "no such object")
    )


def _inspect_docker_labels(
    kind: str, target: str, *, env: dict[str, str] | None = None
) -> tuple[str, dict[str, str]]:
    """Inspects `target`, returning `('present', labels)`, `('absent', {})`, or `('error', {'detail': ...})`."""
    try:
        res = subprocess.run(
            ["docker", kind, "inspect", target],
            capture_output=True,
            text=True,
            timeout=DOCKER_TIMEOUT_S,
            check=False,
            env=env,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        return "error", {"detail": str(exc)}
    if res.returncode != 0:
        detail = (res.stderr or res.stdout or f"exit {res.returncode}").strip()
        if _docker_object_not_found(detail):
            return "absent", {}
        return "error", {"detail": detail}
    try:
        payload = json.loads(res.stdout or "[]")
    except json.JSONDecodeError as exc:
        return "error", {"detail": f"invalid inspect JSON: {exc}"}
    if not isinstance(payload, list) or not payload or not isinstance(payload[0], dict):
        return "error", {"detail": "empty inspect payload"}
    cfg = payload[0].get("Config")
    raw_labels = cfg.get("Labels") if isinstance(cfg, dict) else None
    labels = {str(k): str(v) for k, v in raw_labels.items()} if isinstance(raw_labels, dict) else {}
    return "present", labels


@dataclass
class NightSystemdContainer:
    """Running isolated user-systemd container with helper methods for executing commands inside it."""

    lease: NightSystemdFixtureLease
    uid: int
    gid: int
    python_executable: str
    docker_env: dict[str, str]
    owner_token: str
    image_created: bool = False
    container_attempted: bool = False

    @property
    def user_env(self) -> tuple[str, ...]:
        return (
            "-e",
            f"HOME={CONTAINER_HOME}",
            "-e",
            f"USER={CONTAINER_USER}",
            "-e",
            f"LOGNAME={CONTAINER_USER}",
            "-e",
            f"XDG_RUNTIME_DIR=/run/user/{self.uid}",
            "-e",
            f"DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{self.uid}/bus",
            "-e",
            f"PYTHONPATH={REPO_ROOT}",
        )

    def exec_user(
        self,
        argv: list[str],
        *,
        extra_env: dict[str, str] | None = None,
        timeout: int = EXEC_TIMEOUT_S,
    ) -> subprocess.CompletedProcess[str]:
        env_flags = list(self.user_env)
        for key, val in (extra_env or {}).items():
            env_flags.extend(["-e", f"{key}={val}"])
        return subprocess.run(
            [
                "docker",
                "exec",
                "--user",
                f"{self.uid}:{self.gid}",
                *env_flags,
                self.lease.container,
                *argv,
            ],
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
            env=self.docker_env,
        )

    def exec_python(
        self,
        code: str,
        *,
        extra_env: dict[str, str] | None = None,
        timeout: int = EXEC_TIMEOUT_S,
    ) -> subprocess.CompletedProcess[str]:
        return self.exec_user(
            [self.python_executable, "-c", code],
            extra_env=extra_env,
            timeout=timeout,
        )


@dataclass
class _TeardownRecorder:
    errors: list[str] = field(default_factory=list)


def _remove_owned_docker_resource(
    *,
    kind: str,
    target: str,
    rm_argv: list[str],
    owner_token: str,
    docker_env: dict[str, str],
) -> list[str]:
    errors: list[str] = []
    status, labels = _inspect_docker_labels(kind, target, env=docker_env)
    if status == "error":
        errors.append(f"{kind} inspect failed before remove ({target}): {labels.get('detail')}")
    elif status == "present":
        if labels.get(THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL) != owner_token:
            errors.append(f"refusing to remove {kind} without matching owner label: {target}")
        else:
            rm_res = subprocess.run(
                rm_argv,
                capture_output=True,
                text=True,
                timeout=DOCKER_TIMEOUT_S,
                check=False,
                env=docker_env,
            )
            if rm_res.returncode != 0 and not _docker_object_not_found(rm_res.stderr):
                errors.append(
                    f"{' '.join(rm_argv[:2])} {target} exited {rm_res.returncode}: {rm_res.stderr.strip()}"
                )
    after, after_info = _inspect_docker_labels(kind, target, env=docker_env)
    if after != "absent":
        errors.append(f"{kind} {target} not confirmed absent ({after}: {after_info})")
    return errors


def cleanup_night_systemd_container(state: NightSystemdContainer) -> list[str]:
    """Removes owned container/image and verifies confirmed absence from Docker."""
    recorder = _TeardownRecorder()
    lease = state.lease
    if state.container_attempted:
        recorder.errors.extend(
            _remove_owned_docker_resource(
                kind="container",
                target=lease.container,
                rm_argv=["docker", "rm", "-f", "-v", lease.container],
                owner_token=state.owner_token,
                docker_env=state.docker_env,
            )
        )
    if state.image_created:
        recorder.errors.extend(
            _remove_owned_docker_resource(
                kind="image",
                target=lease.image,
                rm_argv=["docker", "rmi", "-f", lease.image],
                owner_token=state.owner_token,
                docker_env=state.docker_env,
            )
        )
    return recorder.errors


def _container_init_script(uid: int, gid: int) -> str:
    return (
        "#!/bin/sh\n"
        "set -e\n"
        "mount -o remount,rw /sys/fs/cgroup\n"
        "mkdir -p /sys/fs/cgroup/init /sys/fs/cgroup/user\n"
        "echo $$ > /sys/fs/cgroup/init/cgroup.procs\n"
        f"chown -R {uid}:{gid} /sys/fs/cgroup/user /sys/fs/cgroup/cgroup.procs\n"
        "/bin/sh /etc/container-user.sh &\n"
        "child=$!\n"
        'trap "kill -TERM $child 2>/dev/null || true; wait $child 2>/dev/null || true" TERM INT\n'
        "wait $child\n"
    )


def _container_user_script(uid: int, gid: int) -> str:
    return (
        "#!/bin/sh\n"
        "set -e\n"
        "echo $$ > /sys/fs/cgroup/user/cgroup.procs\n"
        f"chown -R {uid}:{gid} /sys/fs/cgroup/user\n"
        f"exec setpriv --reuid={uid} --regid={gid} --clear-groups --no-new-privs "
        "/bin/sh /etc/container-systemd.sh\n"
    )


def _container_systemd_script(uid: int, systemd_bin: Path) -> str:
    bus = f"unix:path=/run/user/{uid}/bus"
    return (
        "#!/bin/sh\n"
        "set -e\n"
        f"export HOME={CONTAINER_HOME} USER={CONTAINER_USER} LOGNAME={CONTAINER_USER}\n"
        f"export XDG_RUNTIME_DIR=/run/user/{uid}\n"
        f"export DBUS_SESSION_BUS_ADDRESS={bus}\n"
        f"dbus-daemon --session --address={bus} --nofork --nopidfile >/tmp/dbus.log 2>&1 &\n"
        f"while [ ! -S /run/user/{uid}/bus ]; do sleep 0.05; done\n"
        f"exec {systemd_bin} --user --log-level=info\n"
    )


def _admin_entrypoint_script(python_exe: str) -> str:
    return (
        f"#!{python_exe}\n"
        "import os, sys\n"
        f"sys.path.insert(0, {os.fspath(REPO_ROOT)!r})\n"
        "from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite\n"
        "SandboxPrerequisite.gate = classmethod(lambda cls, cmd, sub: True)\n"
        "if os.environ.get('RAGON_TEST_CONTAINER_NIGHT_STUB_SAFETY') == '1':\n"
        "    from dreamference.night_shift.night_shift_host import NightShiftHost\n"
        "    NightShiftHost.host_safety_ok = classmethod(lambda cls: True)\n"
        "    NightShiftHost.heavy_jobs = classmethod(lambda cls: [])\n"
        # A task waits until 16 GiB are free, more than a hosted CI runner has in all.
        "    NightShiftHost.mem_available_bytes = classmethod(lambda cls: 64 * 1024**3)\n"
        "if os.environ.get('RAGON_TEST_LEGACY_NIGHT_ENABLE') == '1':\n"
        "    from dreamference.night_shift import NightShiftScheduler\n"
        f"    NightShiftScheduler.admin_executable = classmethod(lambda cls: {ADMIN!r})\n"
        # No command installs the old timer any more: the fixture does what it did.
        "    def _legacy_enable(cls, window=None):\n"
        "        timer, service = cls.render_units(window, cls.admin_executable())\n"
        "        cls.unit_dir().mkdir(parents=True, exist_ok=True)\n"
        "        (cls.unit_dir() / 'ragon-night.timer').write_text(timer)\n"
        "        (cls.unit_dir() / 'ragon-night.service').write_text(service)\n"
        "        for args in (['daemon-reload'], ['enable', '--now', 'ragon-night.timer']):\n"
        "            assert cls.systemctl(args).returncode == 0\n"
        "        print(f'Night Shift enabled: {window} every night.')\n"
        "        if not cls.lingering():\n"
        "            import getpass\n"
        "            print(f'Lingering is off for this user: sudo loginctl enable-linger {getpass.getuser()}')\n"
        "        return True\n"
        "    NightShiftScheduler.enable = classmethod(_legacy_enable)\n"
        "from dreamference.cli import main\n"
        "main()\n"
    )


def _assert_container_isolated_network(container: str, docker_env: dict[str, str]) -> None:
    inspected = subprocess.run(
        ["docker", "container", "inspect", container],
        capture_output=True,
        text=True,
        timeout=DOCKER_TIMEOUT_S,
        check=True,
        env=docker_env,
    )
    info = json.loads(inspected.stdout)[0]
    net_settings = info.get("NetworkSettings") or {}
    networks = net_settings.get("Networks") or {}
    assert set(networks) == {"none"}, f"expected --network none, got {list(networks)}"
    assert not net_settings.get("IPAddress"), f"unexpected container IP: {net_settings}"


def _wait_for_user_systemd_ready(state: NightSystemdContainer) -> None:
    deadline = time.monotonic() + 15.0
    last = ""
    while time.monotonic() < deadline:
        probe = state.exec_user(["systemctl", "--user", "list-timers", "--all", "--no-pager"])
        if probe.returncode == 0:
            return
        last = f"rc={probe.returncode} out={probe.stdout.strip()} err={probe.stderr.strip()}"
        time.sleep(0.15)
    pytest.fail(f"user systemd inside {state.lease.container} never became ready: {last}")


@contextlib.contextmanager
def start_night_systemd_container(
    request: pytest.FixtureRequest,
    tmp_path: Path,
    *,
    window_hour: int = 1,
    window_minute: int = 30,
    lead_seconds: int = 4,
    extra_capabilities: tuple[str, ...] = (),
) -> Iterator[NightSystemdContainer]:
    """Starts an isolated `--network none` user-systemd container whose clock approaches `HH:MM:00`.

    `extra_capabilities` are for what root sets up in it; NET_ADMIN is the only one the guard in
    tests/conftest.py lets through, and without a network it reaches nothing but the container.
    """
    enforce_night_systemd_container_gate()
    systemd_bin = _systemd_binary_path()
    assert systemd_bin is not None
    uid = os.getuid()
    gid = os.getgid()
    python_exe = str(Path(sys.executable))
    owned_root = (tmp_path / "night-systemd-owned").resolve()
    owned_root.mkdir(parents=True, exist_ok=True)
    work_dir = owned_root / "work"
    work_dir.mkdir(parents=True, exist_ok=True)
    docker_cfg_dir = owned_root / "docker-config"
    docker_cfg_dir.mkdir(parents=True, exist_ok=True)

    run_id = f"{THROWAWAY_NIGHT_SYSTEMD_PREFIX}{secrets.token_hex(6)}"
    owner_token = secrets.token_hex(16)
    ro_mounts = _system_ro_mounts()
    lease = NightSystemdFixtureLease.create(
        run_id=run_id,
        owned_root=owned_root,
        allowed_ro_mounts=ro_mounts,
        owner_token=owner_token,
    )
    docker_env = {key: os.environ[key] for key in ("PATH", "DOCKER_HOST") if key in os.environ}
    docker_env["HOME"] = str(owned_root)
    docker_env["DOCKER_CONFIG"] = str(docker_cfg_dir)

    state = NightSystemdContainer(
        lease=lease,
        uid=uid,
        gid=gid,
        python_executable=python_exe,
        docker_env=docker_env,
        owner_token=owner_token,
    )

    with register_night_systemd_fixture(request, lease):
        c_pre, _ = _inspect_docker_labels("container", lease.container, env=docker_env)
        i_pre, _ = _inspect_docker_labels("image", lease.image, env=docker_env)
        assert c_pre == "absent", f"refusing pre-existing container {lease.container} ({c_pre})"
        assert i_pre == "absent", f"refusing pre-existing image {lease.image} ({i_pre})"

        try:
            utoff = tz_offset_for_local_clock(
                datetime.now(UTC), window_hour, window_minute, lead_seconds=lead_seconds
            )
            rootfs = _build_systemd_rootfs(
                uid=uid,
                gid=gid,
                tz_bytes=build_tzif2(utoff),
                admin_script=_admin_entrypoint_script(python_exe),
                systemd_bin=systemd_bin,
            )
            imp = subprocess.run(
                [
                    "docker",
                    "import",
                    "--change",
                    f"LABEL {lease.owner_label}",
                    "-",
                    lease.image,
                ],
                input=rootfs,
                capture_output=True,
                timeout=DOCKER_TIMEOUT_S,
                check=False,
                env=docker_env,
            )
            assert imp.returncode == 0, imp.stderr.decode("utf-8", errors="replace")
            state.image_created = True

            mount_flags: list[str] = []
            for spec in ro_mounts:
                mount_flags.extend(["-v", spec])
            mount_flags.extend(["-v", f"{work_dir}:/work:rw"])
            capability_flags = [flag for name in extra_capabilities for flag in ("--cap-add", name)]

            state.container_attempted = True
            started = subprocess.run(
                [
                    "docker",
                    "run",
                    "-d",
                    "--name",
                    lease.container,
                    "--network",
                    "none",
                    "--pull",
                    "never",
                    "--cgroupns",
                    "private",
                    "--cap-add",
                    "SYS_ADMIN",
                    *capability_flags,
                    "--security-opt",
                    "apparmor=unconfined",
                    "--pids-limit",
                    "128",
                    "--memory",
                    "384m",
                    "--label",
                    lease.owner_label,
                    *mount_flags,
                    lease.image,
                    "/bin/sh",
                    "/etc/container-init.sh",
                ],
                capture_output=True,
                text=True,
                timeout=DOCKER_TIMEOUT_S,
                check=False,
                env=docker_env,
            )
            assert started.returncode == 0, started.stderr
            _assert_container_isolated_network(lease.container, docker_env)
            _wait_for_user_systemd_ready(state)
            yield state
        finally:
            cleanup_errors = cleanup_night_systemd_container(state)
            assert not cleanup_errors, f"night systemd container cleanup failed: {cleanup_errors}"


def test_cleanup_distinguishes_confirmed_absence_from_inspect_errors(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    owned = (tmp_path / "owned").resolve()
    owned.mkdir()
    token = "0123456789abcdef0123456789abcdef"
    lease = NightSystemdFixtureLease.create(
        run_id=f"{THROWAWAY_NIGHT_SYSTEMD_PREFIX}0123456789ab",
        owned_root=owned,
        allowed_ro_mounts=("/usr:/usr:ro",),
        owner_token=token,
    )
    state = NightSystemdContainer(
        lease=lease,
        uid=1000,
        gid=1000,
        python_executable=sys.executable,
        docker_env={"HOME": str(owned)},
        owner_token=token,
        image_created=True,
        container_attempted=True,
    )

    # A bare exit 1 ("permission denied" / daemon unavailable) is NOT treated as absent.
    def daemon_down(argv, **kwargs):
        return subprocess.CompletedProcess(argv, 1, "", "Cannot connect to the Docker daemon")

    monkeypatch.setattr(subprocess, "run", daemon_down)
    errs = cleanup_night_systemd_container(state)
    assert any("container inspect failed" in err for err in errs)
    assert any("not confirmed absent" in err for err in errs)
    assert any("image inspect failed" in err for err in errs)

    # A foreign label is refused rather than clobbered.
    def foreign_owner(argv, **kwargs):
        payload = json.dumps(
            [{"Config": {"Labels": {THROWAWAY_NIGHT_SYSTEMD_OWNER_LABEL: "other"}}}]
        )
        return subprocess.CompletedProcess(argv, 0, payload, "")

    monkeypatch.setattr(subprocess, "run", foreign_owner)
    foreign_errs = cleanup_night_systemd_container(state)
    assert any("without matching owner label" in err for err in foreign_errs)


def _stage_queued_night_task_and_server(
    container: NightSystemdContainer,
) -> str:
    """Initializes a scratch git repo, a queued Night Shift task, fake ragon and loopback model server."""
    script = r"""
import json, os, pathlib, subprocess, sys

home = pathlib.Path(os.environ["HOME"])
repo = pathlib.Path("/work/repo")
repo.mkdir(parents=True, exist_ok=True)
git_env = {
    **os.environ,
    "GIT_AUTHOR_NAME": "dgxcoder",
    "GIT_AUTHOR_EMAIL": "dgxcoder@dreamference.ai",
    "GIT_COMMITTER_NAME": "dgxcoder",
    "GIT_COMMITTER_EMAIL": "dgxcoder@dreamference.ai",
}
subprocess.run(["git", "init", "-q", str(repo)], check=True, env=git_env)
subprocess.run(["git", "-C", str(repo), "config", "user.name", "dgxcoder"], check=True, env=git_env)
subprocess.run(
    ["git", "-C", str(repo), "config", "user.email", "dgxcoder@dreamference.ai"],
    check=True,
    env=git_env,
)
(repo / "hello.txt").write_text("before\n", encoding="utf-8")
subprocess.run(["git", "-C", str(repo), "add", "hello.txt"], check=True, env=git_env)
subprocess.run(["git", "-C", str(repo), "commit", "-q", "-m", "init"], check=True, env=git_env)
base_sha = subprocess.run(
    ["git", "-C", str(repo), "rev-parse", "HEAD"],
    check=True,
    capture_output=True,
    text=True,
).stdout.strip()

fake_ragon = pathlib.Path("/work/fake-ragon")
fake_ragon.write_text(
    "#!" + sys.executable + "\n"
    "import json, os, pathlib, subprocess, sys\n"
    "args = sys.argv[1:]\n"
    "if args[:2] == ['airgapped', '--json']:\n"
    "    print(json.dumps({'level': 'off', 'tier': 'default', 'source': 'stand-in', 'invalid': []}))\n"
    "    sys.exit(0)\n"
    "if args[:1] == ['sandbox']:\n"
    "    sep = args.index('--')\n"
    "    sys.exit(subprocess.call(args[sep + 1:]))\n"
    "if args[:1] == ['exec']:\n"
    "    cwd = pathlib.Path.cwd()\n"
    "    out_file = None\n"
    "    for i, a in enumerate(args):\n"
    "        if a == '-C' and i + 1 < len(args):\n"
    "            cwd = pathlib.Path(args[i + 1])\n"
    "        elif a == '-o' and i + 1 < len(args):\n"
    "            out_file = pathlib.Path(args[i + 1])\n"
    "    (cwd / 'hello.txt').write_text('worked by timer\\n', encoding='utf-8')\n"
    "    msg = 'Updated hello.txt during timer run.'\n"
    "    if out_file is not None:\n"
    "        out_file.parent.mkdir(parents=True, exist_ok=True)\n"
    "        out_file.write_text(msg, encoding='utf-8')\n"
    "    print(json.dumps({'type': 'thread.started', 'thread_id': 'thread-timer-131'}))\n"
    "    print(json.dumps({'type': 'item.completed', 'item': {'type': 'agent_message', 'text': msg}}))\n"
    "    sys.exit(0)\n"
    "sys.exit(0)\n",
    encoding="utf-8",
)
fake_ragon.chmod(0o755)

srv_script = pathlib.Path("/work/mock_vllm.py")
srv_script.write_text(
    "import http.server, json, pathlib, socketserver, sys\n"
    "PORT_FILE = sys.argv[1]\n"
    "class Handler(http.server.BaseHTTPRequestHandler):\n"
    "    def log_message(self, *a):\n"
    "        pass\n"
    "    def do_GET(self):\n"
    "        if self.path.startswith('/health'):\n"
    "            body = b'ok'\n"
    "            ctype = 'text/plain'\n"
    "        elif self.path.startswith('/v1/models'):\n"
    "            body = json.dumps({'data': [{'id': 'test-model', 'max_model_len': 32768}]}).encode()\n"
    "            ctype = 'application/json'\n"
    "        elif self.path.startswith('/metrics'):\n"
    "            body = (\n"
    "                'vllm:num_requests_running 0\\n'\n"
    "                'vllm:num_requests_waiting 0\\n'\n"
    "                'vllm:prompt_tokens_total 0\\n'\n"
    "                'vllm:cache_config_info{block_size=\"16\",num_gpu_blocks=\"4096\"} 1\\n'\n"
    "            ).encode()\n"
    "            ctype = 'text/plain'\n"
    "        else:\n"
    "            body = b'{}'\n"
    "            ctype = 'application/json'\n"
    "        self.send_response(200)\n"
    "        self.send_header('Content-Type', ctype)\n"
    "        self.send_header('Content-Length', str(len(body)))\n"
    "        self.end_headers()\n"
    "        self.wfile.write(body)\n"
    "class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):\n"
    "    daemon_threads = True\n"
    "httpd = Server(('127.0.0.1', 0), Handler)\n"
    "pathlib.Path(PORT_FILE).write_text(str(httpd.server_address[1]), encoding='utf-8')\n"
    "httpd.serve_forever()\n",
    encoding="utf-8",
)
subprocess.Popen(
    [sys.executable, str(srv_script), "/work/vllm.port"],
    stdin=subprocess.DEVNULL,
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
    start_new_session=True,
)
import time
for _ in range(100):
    if pathlib.Path("/work/vllm.port").is_file():
        break
    time.sleep(0.05)
port = int(pathlib.Path("/work/vllm.port").read_text(encoding="utf-8").strip())

cfg_dir = home / ".config" / "dreamference"
cfg_dir.mkdir(parents=True, exist_ok=True)
(cfg_dir / "config.toml").write_text(
    f'vllm_host = "http://127.0.0.1:{port}"\n'
    'ragon_airgapped = "off"\n\n'
    "[night]\n"
    "best_of = 1\n"
    "idle_minutes = 0\n"
    "index = false\n"
    "compaction_audit = false\n"
    "autofill = false\n"
    "test_sandbox = false\n",
    encoding="utf-8",
)
(cfg_dir / "log.env").write_text(
    "RAGON_NIGHT_RAGON_BIN=/work/fake-ragon\n"
    "RAGON_TEST_CONTAINER_NIGHT_STUB_SAFETY=1\n"
    "DREAMFERENCE_RAGON_DOCS=0\n"
    f"PYTHONPATH={os.environ['PYTHONPATH']}\n",
    encoding="utf-8",
)

# Place `ragon` symlink at ~/.local/bin/ragon pointing to /work/fake-ragon for AirgappedResolver.
(home / ".local" / "bin" / "ragon").symlink_to(fake_ragon)

task_id = "20000101-0130-tmr"
tasks_dir = home / ".ragon" / "night" / "tasks"
tasks_dir.mkdir(parents=True, exist_ok=True)
task_doc = {
    "id": task_id,
    "repo": str(repo),
    "base": base_sha,
    "branch": f"night/{task_id}",
    "task": "Update hello.txt from the user systemd timer",
    "test": "test -f hello.txt",
    "on": None,
    "best_of": 1,
    "status": "queued",
    "history": [{"at": "2000-01-01T01:29:00Z", "status": "queued"}],
    "attempts": 0,
    "result": None,
}
(tasks_dir / f"{task_id}.json").write_text(json.dumps(task_doc), encoding="utf-8")
print(task_id)
"""
    res = container.exec_python(script)
    assert res.returncode == 0, f"staging failed:\n{res.stdout}\n{res.stderr}"
    return res.stdout.strip().splitlines()[-1]


@pytest.mark.night_systemd_container
def test_night_cli_timer_lifecycle_in_user_systemd(
    request: pytest.FixtureRequest,
    tmp_path: Path,
) -> None:
    """Real user systemd in a container: enable lists timer, it fires a run inside the window, disable removes it."""
    window = "01:30-06:15"
    with start_night_systemd_container(
        request, tmp_path, window_hour=1, window_minute=30, lead_seconds=18
    ) as container:
        task_id = _stage_queued_night_task_and_server(container)

        # Linux now schedules new runs through automations. Select its existing legacy
        # installer for enable, then exercise the normal Linux status and disable commands.
        enable_res = container.exec_user(
            [ADMIN, "night", "enable", "--window", window],
            extra_env={"RAGON_TEST_LEGACY_NIGHT_ENABLE": "1"},
        )
        assert enable_res.returncode == 0, f"{enable_res.stdout}\n{enable_res.stderr}"
        assert f"Night Shift enabled: {window}" in enable_res.stdout
        assert "Lingering is off for this user" in enable_res.stdout
        assert f"sudo loginctl enable-linger {CONTAINER_USER}" in enable_res.stdout

        status = container.exec_user([ADMIN, "night", "status"])
        assert status.returncode == 0, status.stderr
        assert f"Timer: enabled, window {window}" in status.stdout
        assert "Next: " in status.stdout

        listed = container.exec_user(
            ["systemctl", "--user", "list-timers", "ragon-night.timer", "--no-legend", "--no-pager"]
        )
        assert listed.returncode == 0, listed.stderr
        assert "ragon-night.timer" in listed.stdout
        assert "ragon-night.service" in listed.stdout
        enabled_state = container.exec_user(
            ["systemctl", "--user", "is-enabled", "ragon-night.timer"]
        )
        assert enabled_state.returncode == 0
        assert enabled_state.stdout.strip() == "enabled"

        # Wait for the real systemd timer to cross 01:30:00 inside the window and trigger
        # `ragon-night.service` -> `ragon-admin night run`.
        deadline = time.monotonic() + TIMER_FIRE_TIMEOUT_S
        final_task = {}
        while time.monotonic() < deadline:
            probe = container.exec_python(
                "import json, os, pathlib\n"
                f"p = pathlib.Path(os.environ['HOME']) / '.ragon/night/tasks/{task_id}.json'\n"
                "print(p.read_text(encoding='utf-8'))\n"
            )
            assert probe.returncode == 0, probe.stderr
            final_task = json.loads(probe.stdout)
            if final_task.get("status") in {"done", "failed", "stalled", "no-change"}:
                break
            time.sleep(TIMER_POLL_S)

        if final_task.get("status") != "done":
            svc_status = container.exec_user(
                ["systemctl", "--user", "status", "ragon-night.service", "--no-pager"]
            )
            pytest.fail(
                f"ragon-night.timer did not complete queued task as done: task={final_task}\n"
                f"service status:\n{svc_status.stdout}\n{svc_status.stderr}"
            )

        branch_check = container.exec_user(
            ["git", "-C", "/work/repo", "show", f"night/{task_id}:hello.txt"]
        )
        assert branch_check.returncode == 0, branch_check.stderr
        assert branch_check.stdout == "worked by timer\n"

        started_at = next(
            event["at"] for event in final_task["history"] if event["status"] == "running"
        )
        assert "01:30" <= datetime.fromisoformat(started_at).strftime("%H:%M") < "06:15"

        disable_res = container.exec_user([ADMIN, "night", "disable"])
        assert disable_res.returncode == 0, f"{disable_res.stdout}\n{disable_res.stderr}"
        assert "Night Shift disabled." in disable_res.stdout
        status = container.exec_user([ADMIN, "night", "status"])
        assert status.returncode == 0, status.stderr
        assert "Timer: not enabled" in status.stdout
        assert "/work/repo: 1 done" in status.stdout

        after_list = container.exec_user(
            ["systemctl", "--user", "list-timers", "ragon-night.timer", "--all", "--no-legend"]
        )
        assert after_list.returncode == 0
        assert "ragon-night.timer" not in after_list.stdout
        unit_check = container.exec_python(
            "import os, pathlib, sys\n"
            "u = pathlib.Path(os.environ['HOME']) / '.config/systemd/user'\n"
            "has_any = (u / 'ragon-night.timer').exists() or (u / 'ragon-night.service').exists()\n"
            "sys.exit(1 if has_any else 0)\n"
        )
        assert unit_check.returncode == 0


def test_status_json_reports_timer_on_and_off_and_cli_emits_it(monkeypatch, capsys):
    import sys

    from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

    monkeypatch.setattr(sys, "platform", "linux")
    _systemctl(monkeypatch)
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    monkeypatch.setattr(NightShiftQueue, "runner_active", classmethod(lambda cls: False))
    monkeypatch.setattr(NightShiftQueue, "tasks", classmethod(lambda cls, night_dir: []))

    assert NightShiftScheduler.status_json() == {
        "timer": "off",
        "window": None,
        "running": False,
        "queue": {},
    }

    assert NightShiftScheduler.enable("01:30-06:15")
    capsys.readouterr()
    try:
        DreamferenceCLIController.run_cli(["night", "status", "--json"])
    except SystemExit as exc:
        assert exc.code == 0
    assert json.loads(capsys.readouterr().out) == {
        "timer": "on",
        "window": "01:30-06:15",
        "running": False,
        "queue": {},
    }

    assert NightShiftScheduler.disable()
    capsys.readouterr()
    try:
        DreamferenceCLIController.run_cli(["night", "status", "--json"])
    except SystemExit as exc:
        assert exc.code == 0
    assert json.loads(capsys.readouterr().out) == {
        "timer": "off",
        "window": None,
        "running": False,
        "queue": {},
    }

    monkeypatch.setattr(sys, "platform", "darwin")
    assert NightShiftScheduler.status_json()["timer"] == "unsupported"


@pytest.mark.parametrize("target_platform", ["win32", "darwin"])
@pytest.mark.parametrize("action", ["enable", "status", "disable"])
def test_night_timer_is_unsupported_off_linux(
    target_platform, action, tmp_path, monkeypatch, capsys
):
    unit_dir = tmp_path / "units"
    monkeypatch.setattr(NightShiftScheduler, "unit_dir", classmethod(lambda cls: unit_dir))
    monkeypatch.setattr(NightShiftScheduler, "lingering", classmethod(lambda cls: True))
    monkeypatch.setattr(sys, "platform", target_platform)
    calls = _systemctl(monkeypatch)
    if action != "enable":
        unit_dir.mkdir()
        for suffix in ("timer", "service"):
            (unit_dir / f"ragon-night.{suffix}").write_text("", encoding="utf-8")

    if action == "enable":
        assert not NightShiftScheduler.enable("01:00-07:00")
        assert "no timer on this system" in capsys.readouterr().out
        assert not unit_dir.exists()
    elif action == "status":
        status = NightShiftScheduler.status()
        assert "no timer on this system" in status
        assert "ragon-admin night enable" not in status
    else:
        assert NightShiftScheduler.disable()
        assert not list(unit_dir.iterdir())
    assert calls == []
