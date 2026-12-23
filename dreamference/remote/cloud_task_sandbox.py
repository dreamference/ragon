"""The command line and environment a cloud task's process runs with (RS-1)."""

import os
import shutil
import sys
from collections.abc import Callable
from typing import Final

from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_task_rules import IMAGE, KEPT_ENV, TASK_HOME, WINDOWS
from dreamference.remote.cloud_task_space import Space

MODEL_ENDPOINT: Final[str] = "RAGON_API_BASE"
LINUX_TOOLS: Final[tuple[str, ...]] = ("podman", "ip")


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
            which: Finds a program on PATH (Linux needs `podman` and `ip`).
        """
        self.platform = platform
        self.linux = platform.startswith("linux")
        self.mac = platform == plat.DARWIN
        self.windows = platform == WINDOWS
        self.ragon = ragon
        self.exists = exists
        self.which = which
        self.windows_verified = windows_verified
        self.profile = profile
        self.model_env = {k: v for k, v in (model_env or {}).items() if k == MODEL_ENDPOINT}

    def ready(self) -> bool:
        """Whether this platform's sandbox can wrap a task now (checked before anything is cloned)."""
        if self.linux:
            return all(self.which(tool) for tool in LINUX_TOOLS)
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
        env_flags = [flag for name in sorted(self.model_env) for flag in ("--env", name)]
        return [
            "podman", "run", "--rm", "--interactive",
            "--name", space.netns,
            f"--network=ns:/run/netns/{space.netns}",
            "--cap-drop=all", "--security-opt=no-new-privileges", "--read-only", "--tmpfs=/tmp",
            "--pids-limit=512",
            "--userns=auto",
            "--volume", f"{space.work}:/work:rw",
            "--volume", f"{space.home}:{TASK_HOME}:rw",
            "--workdir", "/work",
            "--env", f"HOME={TASK_HOME}",
            *env_flags,
            IMAGE,
            *command,
        ]  # fmt: skip
