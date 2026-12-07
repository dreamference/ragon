"""The command line and environment a cloud task's process runs with (RS-1)."""

import os
import sys

from dreamference.remote.cloud_task_rules import IMAGE, KEPT_ENV, TASK_HOME
from dreamference.remote.cloud_task_space import Space


class Sandbox:
    """Builds the command line and the environment a task's process runs with."""

    def __init__(
        self, platform: str = sys.platform, model_env: dict[str, str] | None = None
    ) -> None:
        """Set up.

        Args:
            platform: `sys.platform`; Linux gets a container, the others the node's own sandbox.
            model_env: The model endpoint settings a task needs (`RAGON_*` names only); never a token
                of the node's own.
        """
        self.linux = platform.startswith("linux")
        self.model_env = {k: v for k, v in (model_env or {}).items() if k.startswith("RAGON_")}

    def environment(self, space: Space) -> dict[str, str]:
        """The scrubbed environment: a short allow list, the task's own home, the model settings."""
        env = {name: os.environ[name] for name in KEPT_ENV if name in os.environ}
        env.update(self.model_env)
        env["HOME"] = str(space.home)
        env["USERPROFILE"] = str(space.home)
        return env

    def wrap(self, space: Space, command: list[str]) -> list[str]:
        """The command, inside a fresh container on Linux, as it is elsewhere."""
        if not self.linux:
            return command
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
