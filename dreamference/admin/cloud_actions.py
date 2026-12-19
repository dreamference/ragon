"""`ragon-admin cloud` actions: switch cloud tasks on/off, inspect status, manage environments (§7.5)."""

import json
import os
import secrets
import stat
from pathlib import Path
from typing import Any, Final

from dreamference.remote.cloud_job_consumer import REPORTS_DIR, CloudJobConsumer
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
            handle.write(json.dumps({"enabled": bool(enabled)}).encode())
        if target.is_symlink():
            return 1, {"ok": False, "error": "Refusing symlinked cloud.json."}
        temp.replace(target)
    except OSError as error:
        return 1, {"ok": False, "error": str(error)}
    finally:
        temp.unlink(missing_ok=True)
    return 0, {"ok": True, "enabled": bool(enabled), "state_dir": str(root)}


def cloud_status(state_dir: Path | None = None) -> tuple[int, dict[str, Any]]:
    """Inspect this node's cloud-task switch, role, environments, tasks and local queues.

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
    return 0, {
        "ok": True,
        "enabled": cloud.enabled(),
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
