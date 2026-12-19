"""User launch agent for the public certificate's periodic renewal on macOS."""

import plistlib
from pathlib import Path

from dreamference.remote.remote_launchd import RENEW_LABEL, RemoteLaunchd
from dreamference.remote.remote_public_web_timer import PublicWebTimer


class MacPublicWebTimer(PublicWebTimer):
    """Runs the existing renewal command in the signed-in user's session."""

    @classmethod
    def install(cls) -> bool:
        """Installs the same six-hour renewal interval as the user timer."""
        admin = str(Path.home() / ".local/bin/ragon-admin")
        job = plistlib.dumps(
            {
                "Label": RENEW_LABEL,
                "ProgramArguments": [admin, "web", "public", "renew"],
                "StartInterval": 21600,
                "LimitLoadToSessionType": "Aqua",
            }
        )
        return RemoteLaunchd._install_jobs(((RENEW_LABEL, job),))

    @classmethod
    def state(cls) -> str:
        """Returns the renewal agent's observed job state."""
        return RemoteLaunchd.state(RENEW_LABEL)
