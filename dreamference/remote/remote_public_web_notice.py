"""The public page's certificate notice into the node's notice channel (PW-24).

The channel is the node monitor's outbox: `ragon-node-monitor notice-add` stores one notice for every
bound admin, and the monitor notices of `policy.json` (`/api/monitor/notices`) hand it to the admin's
phone. This module only calls that command; the text comes from `remote_public_web_rules`.
"""

import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_certificate import PublicWebCertificate

MONITOR: Final[str] = "~/.local/bin/ragon-node-monitor"
TIMEOUT_S: Final[int] = 30
TEXT_LIMIT: Final[int] = 400


class PublicWebNotice:
    """Puts one notice into the outbox; True only when the monitor stored it."""

    def __init__(
        self,
        monitor: Path | None = None,
        run: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
    ) -> None:
        """`run` is the seam the tests replace."""
        self.monitor: Path = (monitor or Path(MONITOR)).expanduser()
        self._run = run

    def send(self, text: str) -> bool:
        """Stores `text`; False (the notice is not recorded as sent) when the monitor is missing or refuses."""
        if not self.monitor.is_file():
            return False
        try:
            result = self._run(
                [str(self.monitor), "notice-add", "--text", text[:TEXT_LIMIT]],
                capture_output=True,
                text=True,
                timeout=TIMEOUT_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0


def deliver(
    notice: PublicWebNotice,
    certificate: PublicWebCertificate,
    page: tuple[str, bool],
    text: str,
    *,
    caa: bool,
) -> str | None:
    """Stores a notice of `page` (name, staging) and records it as sent; what to say when that failed."""
    if not notice.send(text):
        subject = "CAA" if caa else "expiry"
        return (
            f"The {subject} notice could not be stored in the node monitor's outbox; "
            "retried next run."
        )
    name, staging = page
    try:
        certificate.notice_sent(name, staging=staging, caa=caa)
    except (PublicRouteError, OSError):
        return "The notice went out but could not be recorded; it may repeat on the next run."
    return None
