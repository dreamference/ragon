"""Manage the local Windows Advisor stage through the Service Control Manager."""

import os
import subprocess
from pathlib import Path
from typing import Final

SERVICE_NAME: Final = "RagonAdvisor"
SERVICE_ACCOUNT: Final = rf"NT SERVICE\{SERVICE_NAME}"
_RUNNING: Final = "Running"
_EXE_SUFFIX: Final = ".exe"
_SERVICE: Final = (
    f"$ErrorActionPreference = 'Stop'; $service = Get-Service -Name '{SERVICE_NAME}'; "
)
_WAIT: Final = "[TimeSpan]::FromSeconds(20)"


class WindowsServiceManager:
    """Register a service-aware stage executable and control its local lifecycle."""

    def install(self, executable: Path, model_dir: Path, half: int, peer: str) -> None:
        """Register the stage for manual startup under its dedicated virtual service account."""
        if not executable.is_absolute() or executable.suffix.lower() != _EXE_SUFFIX:
            raise ValueError("The Advisor stage service executable must be an absolute .exe path.")
        if not executable.is_file():
            raise OSError("The Advisor stage service executable is missing.")
        image = subprocess.list2cmdline(
            [
                str(executable),
                "--stage",
                str(half),
                "--model-dir",
                str(model_dir.resolve()),
                "--peer",
                peer,
            ]
        )
        self._run(
            "install",
            "sc.exe",
            "create",
            SERVICE_NAME,
            "binPath=",
            image,
            "start=",
            "demand",
            "obj=",
            SERVICE_ACCOUNT,
            "DisplayName=",
            "Ragon Advisor stage",
        )

    def start(self) -> None:
        """Start the installed stage and wait until SCM reports it running."""
        self._transition("start", "Start", _RUNNING)

    def stop(self) -> None:
        """Stop the installed stage and wait until SCM reports it stopped."""
        self._transition("stop", "Stop", "Stopped")

    def restart(self) -> None:
        """Wait for stop to complete before starting the stage again."""
        self.stop()
        self.start()

    def uninstall(self) -> None:
        """Remove the stopped service registration."""
        self._run("remove", "sc.exe", "delete", SERVICE_NAME)

    def healthy(self) -> bool:
        """Report whether SCM currently sees the local stage running."""
        result = self._powershell(
            "check health of", _SERVICE + "[Console]::WriteLine($service.Status.ToString())"
        )
        return result.stdout.strip() == _RUNNING

    def _transition(self, operation: str, verb: str, target: str) -> None:
        pending = f"{verb}Pending"
        self._powershell(
            operation,
            _SERVICE
            + f"if ($service.Status -ne '{target}' -and $service.Status -ne '{pending}') "
            + f"{{ {verb}-Service -InputObject $service }}; "
            + f"$service.WaitForStatus('{target}', {_WAIT})",
        )

    def _powershell(self, operation: str, script: str) -> subprocess.CompletedProcess[str]:
        return self._run(
            operation,
            r"WindowsPowerShell\v1.0\powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        )

    @staticmethod
    def _run(operation: str, tool: str, *args: str) -> subprocess.CompletedProcess[str]:
        system = Path(os.environ["SYSTEMROOT"]) / "System32"
        try:
            return subprocess.run(
                [str(system / tool), *args],
                check=True,
                capture_output=True,
                text=True,
                timeout=30,
            )
        except (OSError, subprocess.SubprocessError) as error:
            code = error.returncode if isinstance(error, subprocess.CalledProcessError) else None
            detail = f" (exit {code})" if code is not None else ""
            raise OSError(
                f"Could not {operation} Windows service {SERVICE_NAME}{detail}."
            ) from error
