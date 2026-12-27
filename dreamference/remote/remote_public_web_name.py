"""`ragon-admin web public name claim|update|release`: a name on a configured name service (PW-17 to PW-19).

The `ragon-name` binary (`ragon-rs/names`, beside `ragon`) keeps the node's name key and talks to the
name service. Before it is run, `claim` and `update` need `[features] public_names` on, and every
command needs `/airgapped` off; `release` also works with the switch off, so a name can always be
given back. The binary itself takes a level that is not the word `off` as `on`.
"""

import os
import subprocess
from pathlib import Path
from typing import Final

from dreamference.config.airgapped_resolver import AIRGAPPED_OFF, AirgappedResolver
from dreamference.node.node_settings import NodeSettings

NAME_BINARY: Final[str] = "ragon-name"
CLAIM: Final[str] = "claim"
UPDATE: Final[str] = "update"
RELEASE: Final[str] = "release"
STATE_DIR: Final[str] = "~/.config/dreamference/name"
# One command is at most two requests, each bounded by the binary's own socket timeouts.
RUN_TIMEOUT_SECONDS: Final[int] = 120
EXIT_FAILED: Final[int] = 1
SWITCH_OFF: Final[str] = (
    "Public web names are not turned on in this release: add `public_names = true` "
    "under `[features]` in ~/.config/dreamference/config.toml and set the name service "
    "with `--service https://<host>` or `RAGON_NAME_SERVICE` to use them."
)
AIRGAPPED_REFUSAL: Final[str] = (
    "The name service is not used while /airgapped is on: turn it off to claim, update or release a name."
)


class PublicWebName:
    """Runs the node's name commands."""

    @classmethod
    def executable(cls) -> Path:
        """The `ragon-name` beside the built `ragon`, never one found on PATH."""
        ragon = Path(AirgappedResolver.binary())
        return ragon.with_name(NAME_BINARY + ragon.suffix)

    @classmethod
    def run(
        cls,
        verb: str,
        name: str | None = None,
        address: str | None = None,
        service: str | None = None,
    ) -> int:
        """Runs one name command, or says why it is refused.

        Args:
            verb: `claim`, `update` or `release`.
            name: The name to claim.
            address: The relay box's public address, for `claim` and `update`.
            service: The name service's `https://` address; `RAGON_NAME_SERVICE` when None.

        Returns:
            int: The exit code; 1 when nothing was run.
        """
        if verb != RELEASE and not NodeSettings.public_names():
            print(SWITCH_OFF)
            return EXIT_FAILED
        try:
            level = AirgappedResolver.level()
        except (OSError, ValueError, RuntimeError):
            level = None
        if level != AIRGAPPED_OFF:
            print(AIRGAPPED_REFUSAL)
            return EXIT_FAILED
        binary = cls.executable()
        if not (binary.is_file() and os.access(binary, os.X_OK)):
            print(f"{NAME_BINARY} is not installed on this node.")
            return EXIT_FAILED
        command = [str(binary), "--airgapped", AIRGAPPED_OFF]
        command += ["--state", str(Path(STATE_DIR).expanduser())]
        command += ["--service", service] if service is not None else []
        command += [verb] + ([name] if name else [])
        command += ["--address", address] if address else []
        try:
            return subprocess.run(command, check=False, timeout=RUN_TIMEOUT_SECONDS).returncode
        except (OSError, subprocess.TimeoutExpired) as error:
            print(f"{NAME_BINARY} failed: {error}")
            return EXIT_FAILED


__all__ = ["PublicWebName"]
