"""OpenHands Container Image Detection & Provisioning for Dreamference.

This module provides the OpenHandsInstaller class which verifies Docker availability
and manages pulling the official OpenHands docker image (`ghcr.io/all-hands-ai/openhands`).
"""

import shutil
import subprocess
import sys

# The tag `main` of 2025-10-23, its last build under this name, pinned by its multi-architecture
# digest: what switches its usage statistics off (openhands_runner.py) is proven for this image only.
OPENHANDS_IMAGE: str = (
    "ghcr.io/all-hands-ai/openhands"
    "@sha256:0dcd216f296cace3321e911dfb143d3b13d680aead5b542881dc4c419cc1a676"
)


def _say(message: str) -> None:
    """Write one user-facing line to stdout."""
    sys.stdout.write(f"{message}\n")


class OpenHandsInstaller:
    """Installer and verifier class for OpenHands container image."""

    @classmethod
    def is_docker_available(cls) -> bool:
        """Checks if Docker daemon is running and accessible.

        Returns:
            bool: True if docker command succeeds.
        """
        if shutil.which("docker") is None:
            return False
        try:
            res = subprocess.run(["docker", "ps"], capture_output=True, timeout=3)
            return res.returncode == 0
        except Exception:
            return False

    @classmethod
    def is_image_downloaded(cls) -> bool:
        """Checks if OpenHands container image exists in local Docker engine.

        Returns:
            bool: True if image is present locally.
        """
        if not cls.is_docker_available():
            return False

        try:
            res = subprocess.run(
                # Not `docker images -q`: that lists nothing for a digest-pinned name.
                ["docker", "image", "inspect", "--format", "{{.Id}}", OPENHANDS_IMAGE],
                capture_output=True,
                text=True,
            )
            return res.returncode == 0
        except Exception:
            return False

    @classmethod
    def pull_image_if_missing(cls) -> bool:
        """Pulls OpenHands docker image if missing.

        Returns:
            bool: True if image is available.
        """
        if cls.is_image_downloaded():
            _say(f"✅ OpenHands container image ('{OPENHANDS_IMAGE}') is already pulled.")
            return True

        if not cls.is_docker_available():
            _say("⚠️ Docker daemon is not running or current user lacks docker socket permissions.")
            return False

        _say(f"📦 Pulling OpenHands container image ('{OPENHANDS_IMAGE}')...")
        try:
            res = subprocess.run(["docker", "pull", OPENHANDS_IMAGE], check=False)
            return res.returncode == 0
        except Exception as e:
            _say(f"⚠️ Failed to pull OpenHands image: {e}")
            return False
