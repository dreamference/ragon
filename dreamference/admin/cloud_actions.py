"""`ragon-admin cloud` actions: switch cloud tasks on/off, inspect status, manage environments (§7.5)."""

import json
import os
import plistlib
import secrets
import shutil
import stat
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.remote import cloud_task_check, cloud_task_image
from dreamference.remote.cloud_job_consumer import REPORTS_DIR, CloudJobConsumer
from dreamference.runner.codex_installer import CodexInstaller
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_cloud import (
    CLOUD_FILE,
    COMPLETED,
    FAILED,
    PENDING,
    RUNNING,
    SPOOL_DIR,
    STORE_DIR,
    CloudTasks,
)
from dreamference.vllm_server.model_gate_placement import GatePlacement

JSON_SUFFIX: Final[str] = ".json"
CONSUMER_SERVICE: Final[str] = "ragon-cloud-consumer.service"
CONSUMER_TIMER: Final[str] = "ragon-cloud-consumer.timer"
STAND_ENV: Final[str] = (
    "RAGON_CLOUD_STAND_DIR"  # a box proof's side-by-side stand (see ConsumerTimer)
)
STAND_STEM: Final[str] = "ragon-cloud-consumer-stand"
TICK_EVERY_S: Final[int] = 15
SYSTEMCTL_TIMEOUT_S: Final[int] = 60
TIMER_ON: Final[str] = "on"
TIMER_OFF: Final[str] = "off"
TIMER_FAILED: Final[str] = "failed"
TIMER_MANUAL: Final[str] = "manual"  # no timer on this platform: `ragon-admin cloud tick` by hand
CONSUMER_AGENT: Final[str] = "ai.ragon.cloud-consumer"  # the macOS launchd agent's label
DARWIN: Final[str] = "darwin"
PRIVATE_DIR: Final[int] = 0o700
PRIVATE_FILE: Final[int] = 0o600


def _target_dir(state_dir: Path | None) -> Path:
    """Return the configured gate state folder (or `model_gate.GATE_DIR` by default)."""
    return model_gate.GATE_DIR if state_dir is None else Path(state_dir)


def _ensure_real_dir(folder: Path, mode: int | None = None) -> bool:
    """Create `folder` when missing and verify it is a real directory, not a symlink."""
    try:
        folder.mkdir(parents=True, mode=mode or 0o755, exist_ok=True)
        info = folder.lstat()
        if not stat.S_ISDIR(info.st_mode):
            return False
        if mode is not None:
            folder.chmod(mode)
    except OSError:
        return False
    return True


def _count_json_files(folder: Path) -> int:
    """Count regular `.json` entries in `folder` without following symlinks."""
    try:
        info = folder.lstat()
    except OSError:
        return 0
    if not stat.S_ISDIR(info.st_mode):
        return 0
    try:
        with os.scandir(folder) as entries:
            return sum(
                entry.name.endswith(JSON_SUFFIX) and entry.is_file(follow_symlinks=False)
                for entry in entries
            )
    except OSError:
        return 0


def set_cloud_enabled(enabled: bool, state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """Switch cloud tasks on or off in the gate's state folder (`cloud.json`).

    Args:
        enabled: True to enable cloud tasks, False to return routes to 404.
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit status (0 on success, 1 on refusal) and summary payload.
    """
    root = _target_dir(state_dir)
    if not _ensure_real_dir(root):
        return 1, {"ok": False, "error": "Gate state folder is not a real directory."}
    if enabled:
        for sub in (STORE_DIR, SPOOL_DIR):
            if not _ensure_real_dir(root / sub, PRIVATE_DIR):
                return 1, {"ok": False, "error": f"Could not prepare private {sub} directory."}
    target = root / CLOUD_FILE
    if target.is_symlink():
        return 1, {"ok": False, "error": "Refusing symlinked cloud.json."}
    temp = target.with_name(f".{CLOUD_FILE}.{secrets.token_hex(4)}.tmp")
    try:
        fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, PRIVATE_FILE)
        with os.fdopen(fd, "wb") as handle:
            handle.write(json.dumps({"enabled": bool(enabled), "host": sys.platform}).encode())
        if target.is_symlink():
            return 1, {"ok": False, "error": "Refusing symlinked cloud.json."}
        temp.replace(target)
    except OSError as error:
        return 1, {"ok": False, "error": str(error)}
    finally:
        temp.unlink(missing_ok=True)
    return 0, {"ok": True, "enabled": bool(enabled), "state_dir": str(root)}


def missing_for_tasks(state_dir: Path | None, platform: str = sys.platform) -> list[str]:
    """What this machine lacks to run a cloud task; off Linux the gate itself refuses tasks."""
    if not platform.startswith("linux"):
        return []
    return cloud_task_check.problems(_target_dir(state_dir))


def turn_on(state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """`cloud on`: refuse, and change nothing, while a task could only fail here."""
    missing = missing_for_tasks(state_dir)
    if missing:
        text = "Cloud tasks cannot run on this machine yet. " + " ".join(missing)
        return 1, {"ok": False, "missing": missing, "error": text}
    return set_cloud_enabled(True, state_dir)


def build_image(base: str | None = None) -> tuple[int, dict[str, Any]]:
    """`cloud image`: build the image tasks run in from this machine's own `ragon`."""
    if not sys.platform.startswith("linux"):
        return 1, {"ok": False, "error": "Cloud tasks run on a Linux primary only."}
    ragon = CodexInstaller.get_codex_executable()
    if ragon is None:
        return 1, {"ok": False, "error": "ragon is not installed on this machine."}
    wrong = cloud_task_image.build(Path(ragon), base)
    if wrong is not None:
        return 1, {"ok": False, "error": wrong}
    return 0, {"ok": True, "image": cloud_task_image.IMAGE}


def cloud_status(state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """Inspect this node's cloud-task switch, role, environments, tasks and local queues.

    While cloud tasks are off nothing is started, and `missing` is None: it was not looked for.
    `cloud on` looks before it turns them on.

    Args:
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit status and status payload.
    """
    root = _target_dir(state_dir)
    cloud = CloudTasks(str(root))
    config = GatePlacement(str(root)).config()
    try:
        state = cloud.load()
    except (OSError, ValueError):
        return 1, {"ok": False, "error": "Cloud task state is unreadable."}
    tasks = [t for t in state["tasks"].values() if isinstance(t, dict)]
    counts = {
        key: sum(t.get("status") == key for t in tasks)
        for key in (PENDING, RUNNING, COMPLETED, FAILED)
    }
    enabled = cloud.enabled()
    return 0, {
        "ok": True,
        "enabled": enabled,
        "missing": missing_for_tasks(state_dir) if enabled else None,
        "role": config.role if config is not None else "standalone",
        "node_id": config.node_id if config is not None else None,
        "environments": len(state["environments"]),
        "tasks": counts,
        "spooled_jobs": _count_json_files(root / SPOOL_DIR),
        "waiting_reports": _count_json_files(root / REPORTS_DIR),
    }


def environment_add(
    label: str,
    repo_url: str,
    setup_script: str = "",
    state_dir: Path | None = None,
) -> tuple[int, dict[str, Any]]:
    """Register one cloud-task environment on the primary.

    Args:
        label: Human-readable environment name.
        repo_url: Remote git repository URL (checked by `repo_url_ok`).
        setup_script: Optional bounded setup script.
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit code and created environment record (or error).
    """
    root = _target_dir(state_dir)
    if not _ensure_real_dir(root):
        return 1, {"ok": False, "error": "Gate state folder is not a real directory."}
    cloud = CloudTasks(str(root))
    try:
        env_id = cloud.add_environment(label.strip(), repo_url.strip(), setup_script)
    except (OSError, ValueError) as error:
        return 1, {"ok": False, "error": str(error)}
    if env_id is None:
        return 1, {"ok": False, "error": "Invalid label, repository URL or setup script."}
    return 0, {"ok": True, "id": env_id, "label": label.strip(), "repo_url": repo_url.strip()}


def environment_list(state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """List registered cloud-task environments on the primary.

    Args:
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit code and list of environments.
    """
    root = _target_dir(state_dir)
    cloud = CloudTasks(str(root))
    try:
        state = cloud.load()
    except (OSError, ValueError):
        return 1, {"ok": False, "error": "Cloud task state is unreadable."}
    counts: dict[str, int] = {}
    for task in state["tasks"].values():
        if isinstance(task, dict) and isinstance(task.get("environment_id"), str):
            eid = task["environment_id"]
            counts[eid] = counts.get(eid, 0) + 1
    items = [
        {
            "id": env["id"],
            "label": env["label"],
            "repo_url": env["repo_url"],
            "has_setup": bool(env.get("setup_script")),
            "task_count": counts.get(env["id"], 0),
        }
        for env in state["environments"].values()
        if isinstance(env, dict)
    ]
    return 0, {"ok": True, "environments": items}


def environment_remove(env_id: str, state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """Remove an environment by id when no active task uses it.

    Args:
        env_id: Environment identifier (`env_<hex>`).
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit code and outcome dictionary.
    """
    root = _target_dir(state_dir)
    cloud = CloudTasks(str(root))
    try:
        removed = cloud.remove_environment(env_id.strip())
    except (OSError, ValueError) as error:
        return 1, {"ok": False, "error": str(error)}
    if not removed:
        return 1, {
            "ok": False,
            "error": "Environment not found or currently in use by an active task.",
        }
    return 0, {"ok": True, "removed": env_id.strip()}


def consumer_tick(state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """Run one host spool-consumer and report-flush pass (`CloudJobConsumer.tick`).

    Args:
        state_dir: Optional override for the gate state folder.

    Returns:
        tuple[int, dict[str, Any]]: Exit code 0 and `{"ok": True, "started": ..., "delivered": ...}`.
    """
    root = _target_dir(state_dir)
    counts = CloudJobConsumer(root).tick()
    return 0, {"ok": True, **counts}


class ConsumerTimer:
    """The node's user timer that runs `ragon-admin cloud tick` every few seconds.

    Without it a spooled job waits until someone runs the tick by hand. `ragon-admin cloud on`
    writes and starts it and `cloud off` stops and removes it: a systemd user timer on Linux, a
    launchd agent in the user's domain on macOS (it exists without a graphical login, so a node
    reached over SSH has it too); any other platform reports `manual`.
    """

    @staticmethod
    def run(argv: list[str]) -> int:
        """Run one `systemctl --user` step; its exit code (the tests replace this)."""
        try:
            return subprocess.run(
                argv, capture_output=True, timeout=SYSTEMCTL_TIMEOUT_S, check=False
            ).returncode
        except (OSError, subprocess.TimeoutExpired):
            return 1

    @staticmethod
    def stand() -> str:
        """Returns: str: The stand folder when `RAGON_CLOUD_STAND_DIR` is set, else an empty string.

        A side-by-side proof stand runs with its own HOME, which the user's systemd manager does not
        look in, and must not touch the node's own units: with the variable set the units get their
        own names, live in the account's real unit folder and run the stand's `bin/ragon-admin`
        with the stand's HOME.
        """
        return os.environ.get(STAND_ENV, "").strip()

    @classmethod
    def service_name(cls) -> str:
        """Returns: str: The service unit's file name (the stand has its own)."""
        return f"{STAND_STEM}.service" if cls.stand() else CONSUMER_SERVICE

    @classmethod
    def timer_name(cls) -> str:
        """Returns: str: The timer unit's file name (the stand has its own)."""
        return f"{STAND_STEM}.timer" if cls.stand() else CONSUMER_TIMER

    @classmethod
    def unit_dir(cls) -> Path:
        """Returns: Path: The user's systemd unit folder."""
        if cls.stand():
            import pwd

            home = Path(pwd.getpwuid(os.getuid()).pw_dir)
        else:
            home = Path.home()
        return home / ".config" / "systemd" / "user"

    @classmethod
    def units(cls) -> dict[str, str]:
        """The service and its timer: one tick at a time, in the batch slice.

        Returns:
            dict[str, str]: Unit file name -> text.
        """
        header = "# Written by `ragon-admin cloud on` (cloud tasks, spec 7.5).\n"
        service = (
            header
            + "[Unit]\nDescription=Ragon cloud tasks: claim spooled jobs, retry held reports\n\n"
            + "[Service]\n"
            + UnitLogDirectives.block("remote")
            + "Type=oneshot\nSlice=ragon-batch.slice\nNice=10\n"
            + (
                f"Environment=HOME={Path.home()}\nExecStart={cls.stand()}/bin/ragon-admin cloud tick --json\n"
                if cls.stand()
                else "ExecStart=%h/.local/bin/ragon-admin cloud tick --json\n"
            )
        )
        timer = (
            header
            + "[Unit]\nDescription=Ragon cloud tasks: tick the job consumer\n\n"
            + f"[Timer]\nOnBootSec={TICK_EVERY_S}s\nOnUnitActiveSec={TICK_EVERY_S}s\n"
            + "AccuracySec=1s\n\n[Install]\nWantedBy=timers.target\n"
        )
        return {cls.service_name(): service, cls.timer_name(): timer}

    @classmethod
    def switch(cls, enabled: bool, platform: str = sys.platform) -> str:
        """Start or stop the timer.

        Args:
            enabled: True for `cloud on`, False for `cloud off`.
            platform: `sys.platform`; only Linux has the timer.

        Returns:
            str: `on`, `off`, `failed` (systemd refused a step) or `manual` (no timer here).
        """
        if platform == DARWIN:
            return cls.switch_agent(enabled)
        if not platform.startswith("linux"):
            return TIMER_MANUAL
        folder = cls.unit_dir()
        if not enabled:
            cls.run(["systemctl", "--user", "disable", "--now", cls.timer_name()])
            for name in cls.units():
                (folder / name).unlink(missing_ok=True)
            cls.run(["systemctl", "--user", "daemon-reload"])
            return TIMER_OFF
        try:
            folder.mkdir(parents=True, exist_ok=True)
            for name, text in cls.units().items():
                (folder / name).write_text(text, encoding="utf-8")
        except OSError:
            return TIMER_FAILED
        steps = (
            ["systemctl", "--user", "daemon-reload"],
            ["systemctl", "--user", "enable", "--now", cls.timer_name()],
        )
        return TIMER_ON if all(cls.run(step) == 0 for step in steps) else TIMER_FAILED

    @classmethod
    def agent_path(cls) -> Path:
        """Returns: Path: The macOS agent's definition in the user's LaunchAgents folder."""
        return Path.home() / "Library" / "LaunchAgents" / f"{CONSUMER_AGENT}.plist"

    @classmethod
    def switch_agent(cls, enabled: bool) -> str:
        """Start or stop the macOS agent (launchd's StartInterval is the timer).

        Returns:
            str: `on`, `off` or `failed`.
        """
        uid = os.getuid()
        # macOS refuses `bootstrap user/<uid>` to a non-root caller (rc 5): the gui domain takes
        # it from any session of that user while they are logged in at the console.
        gui = cls.run(["launchctl", "print", f"gui/{uid}"]) == 0
        domain = f"gui/{uid}" if gui else f"user/{uid}"
        definition = cls.agent_path()
        cls.run(["launchctl", "bootout", f"{domain}/{CONSUMER_AGENT}"])  # a stale one first
        if not enabled:
            definition.unlink(missing_ok=True)
            return TIMER_OFF
        admin = shutil.which("ragon-admin") or str(Path.home() / ".local" / "bin" / "ragon-admin")
        agent = {
            "Label": CONSUMER_AGENT,
            "ProgramArguments": [admin, "cloud", "tick", "--json"],
            "StartInterval": TICK_EVERY_S,
            "RunAtLoad": True,
            "Nice": 10,
            "EnvironmentVariables": {"HOME": str(Path.home())},
        }
        try:
            definition.parent.mkdir(parents=True, exist_ok=True)
            definition.write_bytes(plistlib.dumps(agent))
        except OSError:
            return TIMER_FAILED
        started = cls.run(["launchctl", "bootstrap", domain, str(definition)]) == 0
        return TIMER_ON if started else TIMER_FAILED
