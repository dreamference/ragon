"""The air-gap level as the one reader decides it (specs/DREAMFERENCE_RAGON_AIRGAPPED.md §6.5).

Python does not read the level's files itself: it asks `ragon airgapped --json`, whose resolver is
the crate `ragon-rs/airgapped` every Rust component links, and takes `on` whenever it gets no
well-formed answer. The answers it accepts are pinned by the `answer` cases of
`ragon-rs/airgapped/cases.json`, which the desktop app runs too.
"""

import json
import os
import subprocess
from pathlib import Path
from typing import Final

from dreamference.config.airgap_refusal_error import AirgapRefusalError

AIRGAPPED_OFF: Final[str] = "off"
AIRGAPPED_ON: Final[str] = "on"
# What the resolver answers in; no other value is a level.
AIRGAPPED_LEVELS: Final[tuple[str, ...]] = (AIRGAPPED_OFF, AIRGAPPED_ON)
# `ragon airgapped` reads a few small files and opens no socket; longer than this is a fault.
RESOLVE_TIMEOUT_SECONDS: Final[float] = 5.0


class AirgappedResolver:
    """Asks the built `ragon` for the level in force, and fails closed."""

    @classmethod
    def node_is_airgapped(cls) -> bool:
        """Whether this node is air-gapped, by its own level.

        Returns:
            bool: True unless the level is `off`.
        """
        # Imported here: the node package imports this one.
        from dreamference.node.node_job import NodeJob

        return NodeJob.node_airgap_level() != AIRGAPPED_OFF

    @classmethod
    def refuse_fetch(cls, missing: str, how: str, *, user: str | None = None) -> str | None:
        """The sentence that says a download is not made, when this node is air-gapped.

        Args:
            missing: What is not on the node (for example "the Hugging Face weights of 'x'").
            how: How to bring it by hand.
            user: The installing account when preparing a node under sudo.

        Returns:
            str | None: One sentence naming what is missing and how to bring it; None when the
            node is not air-gapped and the download goes ahead.
        """
        airgapped = (
            cls.node_is_airgapped() if user is None else cls._level_for_user(user) != AIRGAPPED_OFF
        )
        if not airgapped:
            return None
        return f"This node is air-gapped, so it does not download what is missing, {missing}: {how}"

    @classmethod
    def _level_for_user(cls, user: str) -> str:
        """Ask the installing account's launcher after dropping root credentials."""
        if not hasattr(os, "geteuid") or os.geteuid() != 0:
            return AIRGAPPED_ON

        import pwd

        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        try:
            account = pwd.getpwnam(user)
        except (KeyError, OSError):
            return AIRGAPPED_ON
        home = Path(account.pw_dir)
        if account.pw_uid == 0 or not home.is_absolute():
            return AIRGAPPED_ON

        # Carry only the resolver's explicit overrides across the account boundary.
        environment = {"HOME": str(home)}
        for key in ("DREAMFERENCE_CONFIG_PATH", "DREAMFERENCE_RAGON_AIRGAPPED"):
            if key in os.environ:
                environment[key] = os.environ[key]
        return cls.level(
            environment=environment,
            binary=CodexBrandedBuilder.executable_path(home),
            run_as=(account.pw_uid, account.pw_gid),
        )

    @classmethod
    def require_fetch(cls, missing: str, how: str) -> None:
        """Lets a download go ahead, or ends the command that needs it with the sentence.

        Args:
            missing: What is not on the node.
            how: How to bring it by hand.

        Raises:
            AirgapRefusalError: When this node is air-gapped, with `refuse_fetch`'s sentence.
        """
        refusal = cls.refuse_fetch(missing, how)
        if refusal:
            raise AirgapRefusalError(refusal)

    @classmethod
    def binary(cls) -> str:
        """The `ragon` that answers: the built one, never one found on PATH.

        Returns:
            str: The executable's path, whether or not it exists.
        """
        # Imported here: the runner package imports this one.
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        return CodexBrandedBuilder.executable_path()

    @classmethod
    def command(
        cls,
        binary: str,
        cwd: Path | None = None,
        thread: str | None = None,
        sealed_by: int | None = None,
    ) -> list[str]:
        """The command line that asks for the level.

        Args:
            binary: The `ragon` to run.
            cwd: The repository whose `dreamference.toml` counts; the current folder if None.
            thread: A session's id, whose level file and seal count first.
            sealed_by: A process whose seal holds its session at `on` (an MCP server's parent).

        Returns:
            list[str]: The arguments, the binary first.
        """
        command = [binary, "airgapped", "--json"]
        if thread:
            command += ["--thread", thread]
        if cwd is not None:
            command += ["--cwd", str(cwd)]
        if sealed_by is not None:
            command += ["--sealed-by", str(sealed_by)]
        return command

    @classmethod
    def parse(cls, stdout: str | None, status: int | None) -> str:
        """The level an answer gives: `off` only from a well-formed answer that says so.

        Args:
            stdout: What the command printed, or None when it did not run.
            status: Its exit status, or None when it did not finish.

        Returns:
            str: `off` or `on`.
        """
        if status != 0 or stdout is None:
            return AIRGAPPED_ON
        try:
            answer = json.loads(stdout)
        except ValueError:
            return AIRGAPPED_ON
        if not isinstance(answer, dict) or answer.get("level") not in AIRGAPPED_LEVELS:
            return AIRGAPPED_ON
        return str(answer["level"])

    @classmethod
    def level(
        cls,
        cwd: Path | None = None,
        thread: str | None = None,
        sealed_by: int | None = None,
        environment: dict[str, str] | None = None,
        binary: str | None = None,
        *,
        run_as: tuple[int, int] | None = None,
    ) -> str:
        """Resolves the level in force; `on` when `ragon` cannot say.

        Args:
            cwd: The repository whose `dreamference.toml` counts; the current folder if None.
            thread: A session's id, whose level file and seal count first.
            sealed_by: A process whose seal holds its session at `on`.
            environment: The environment `ragon` runs in (its `CODEX_HOME` names the session
                files); this process's if None.
            binary: The `ragon` to ask; the built one if None.
            run_as: UID and GID to use for the query, with no inherited supplementary groups.

        Returns:
            str: `off` or `on`.
        """
        command = cls.command(binary or cls.binary(), cwd=cwd, thread=thread, sealed_by=sealed_by)
        try:
            result = subprocess.run(
                command,
                capture_output=True,
                text=True,
                timeout=RESOLVE_TIMEOUT_SECONDS,
                env=environment if environment is not None else dict(os.environ),
                stdin=subprocess.DEVNULL,
                user=run_as[0] if run_as is not None else None,
                group=run_as[1] if run_as is not None else None,
                extra_groups=[] if run_as is not None else None,
                check=False,
            )
        except (OSError, ValueError, subprocess.SubprocessError):
            return AIRGAPPED_ON
        return cls.parse(result.stdout, result.returncode)
