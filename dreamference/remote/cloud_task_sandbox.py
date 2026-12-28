"""The command line and environment a cloud task's process runs with (RS-1)."""

import json
import os
import shutil
import sys
from collections.abc import Callable
from typing import Final

from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_task_rules import (
    IMAGE,
    KEPT_ENV,
    PLACEHOLDER,
    TASK_HOME,
    TASK_LABEL,
    WINDOWS,
)
from dreamference.remote.cloud_task_space import Space
from dreamference.remote.cloud_task_worker import (
    ENTRY,
    NO_DNS,
    PODMAN,
    RELAY_DIR,
    RELAY_PORT,
    RUNTIMES,
    TaskWorker,
    client_environment,
)

MODEL_ENDPOINT: Final[str] = "DREAMFERENCE_VLLM_HOST"  # the address `ragon` reads
# The caps of the job's own unit (`ragon-admin-job@.service`), which a container runs outside of: a
# task must not take the memory the model server needs. /tmp counts, and there is no swap.
LIMITS: Final[tuple[str, ...]] = (
    "--pids-limit=512",
    "--memory=8g",
    "--memory-swap=8g",
    "--cpus=8",
)
TASK_ENDPOINT: Final[str] = f"http://127.0.0.1:{RELAY_PORT}"


class Sandbox:
    """Builds the command line and the environment a task's process runs with."""

    def __init__(  # noqa: PLR0913
        self,
        platform: str = sys.platform,
        model_env: dict[str, str] | None = None,
        ragon: str = "ragon",
        profile: str = plat.DEFAULT_PROFILE,
        exists: Callable[[str], bool] = os.path.exists,
        windows_verified: bool = False,
        which: Callable[[str], str | None] = shutil.which,
        worker: TaskWorker | None = None,
    ) -> None:
        """Set up.

        Args:
            platform: `sys.platform`; Linux gets a container, macOS a Seatbelt profile, Windows
                Ragon's Windows sandbox; any other platform is refused when a command is wrapped.
            model_env: The model endpoint for the task. Node credentials stay on the host.
            ragon: The `ragon` binary the Windows sandbox is started with (and the task runs).
            profile: The Windows sandbox's permission profile.
            windows_verified: True once the Windows sandbox's network denial was proven on a box.
            exists: Whether a file is there (the macOS sandbox tool is checked with it).
            which: Finds a program on PATH (Linux needs one of `RUNTIMES`).
            worker: The runtime and the relay of a Linux task's container.
        """
        self.platform = platform
        self.linux = platform.startswith("linux")
        self.mac = platform == plat.DARWIN
        self.windows = platform == WINDOWS
        self.ragon = ragon
        self.exists = exists
        self.which = which
        self.worker = worker
        self.windows_verified = windows_verified
        self.profile = profile
        self.model_env = {k: v for k, v in (model_env or {}).items() if k == MODEL_ENDPOINT}

    def ready(self) -> bool:
        """Whether this platform's sandbox can wrap a task now (checked before anything is cloned)."""
        if self.linux:
            return any(self.which(program) for program in RUNTIMES)
        try:
            if self.mac:
                plat.check_mac_sandbox()
                plat.check_host_tool(plat.DARWIN, self.ragon)
                return bool(self.exists(plat.SANDBOX_EXEC))
            if self.windows:
                plat.check_windows_sandbox(self.ragon, self.profile, self.windows_verified)
                return True
        except plat.SandboxUnavailableError:
            return False
        return False

    def prepare(self, space: Space, token: str | None) -> None:
        """Give the relay the task's token, and the task a placeholder for it in its own home.

        `ragon` asks for a sign-in when it has none. What it gets is worth nothing: everything in the
        task's folders can be read by the task and end up in its diff.

        Raises:
            OSError: When the file cannot be written.
            ValueError: When the worker has not started.
        """
        if token is None:
            return
        folder = space.home / ".ragon"
        folder.mkdir(mode=0o700)
        path = folder / "auth.json"  # new, never a file or link that was there
        with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as handle:
            json.dump({"OPENAI_API_KEY": PLACEHOLDER}, handle)
        if self.worker is not None:
            self.worker.sign_in(token)

    def runtime_environment(self, space: Space) -> dict[str, str]:
        """What podman or docker itself runs with; the container gets only `--env` values."""
        return self.environment(space) if self.worker is None else client_environment()

    def environment(self, space: Space) -> dict[str, str]:
        """The scrubbed environment: a short allow list, the task's own home, the model settings."""
        env = {name: os.environ[name] for name in KEPT_ENV if name in os.environ}
        env.update(self.model_env)
        env["HOME"] = str(space.home)
        env["USERPROFILE"] = str(space.home)
        if not self.linux:
            env.update(plat.own_tmp(space))
            env["PATH"] = plat.fixed_path(self.platform, dict(os.environ))
        if self.windows:
            env.update(plat.kept_windows(dict(os.environ)))
        return env

    def wrap(self, space: Space, command: list[str]) -> list[str]:
        """The command inside the platform's sandbox; SandboxUnavailableError where there is none."""
        if self.mac:
            plat.check_mac_sandbox()
        if self.mac or self.windows:
            command = plat.task_tool(self.platform, command, self.ragon)
        if self.mac:
            return plat.seatbelt_argv(
                space,
                command,
                port=plat.model_port(self.model_env.get(MODEL_ENDPOINT)),
                tools=plat.tools_root(self.ragon),
                exists=self.exists,
            )
        if self.windows:
            return plat.windows_argv(
                space,
                command,
                ragon=self.ragon,
                profile=self.profile,
                verified=self.windows_verified,
            )
        if not self.linux:
            raise plat.SandboxUnavailableError("This platform has no task sandbox.")
        return self._container(space, command)

    def _container(self, space: Space, command: list[str]) -> list[str]:
        """One container for one command: no network, no rights, the task's two folders."""
        program, entry, volumes = PODMAN, [], [f"{space.work}:/work", f"{space.home}:{TASK_HOME}"]
        if self.worker is not None:
            program, relay = self.worker.container()
            volumes += [f"{relay}:{RELAY_DIR}:ro", f"{relay / NO_DNS}:/etc/resolv.conf:ro"]
            entry = ["sh", "-c", ENTRY, "ragon-task"]
        # The files stay this user's own: rootless podman maps that id in, docker takes it as it is.
        own = ["--userns=keep-id", "--http-proxy=false"] if program == PODMAN else []
        user = f"{os.getuid()}:{os.getgid()}" if hasattr(os, "getuid") else "10001"
        env_flags = [f"--env={name}={self.model_env[name]}" for name in sorted(self.model_env)]
        return [
            program, "run", "--rm", "--interactive", "--pull=never",
            "--name", space.netns, "--label", f"{TASK_LABEL}={space.task_id}",
            "--network=none",
            "--cap-drop=all", "--security-opt=no-new-privileges", "--read-only", "--tmpfs=/tmp",
            *LIMITS, "--log-driver=none",
            f"--user={user}", *own,
            *(part for volume in volumes for part in ("--volume", volume)),
            "--workdir", "/work",
            "--env", f"HOME={TASK_HOME}",
            *env_flags,
            IMAGE,
            *entry,
            *command,
        ]  # fmt: skip
