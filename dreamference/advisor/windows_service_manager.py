"""Manage the local Windows Advisor stage through the Service Control Manager."""

import os
import re
import subprocess
from pathlib import Path
from typing import Final

from dreamference.advisor.registered_stage import RegisteredStage

SERVICE_NAME: Final = "RagonAdvisor"
SERVICE_ACCOUNT: Final = rf"NT SERVICE\{SERVICE_NAME}"
_RUNNING: Final = "Running"
_EXE_SUFFIX: Final = ".exe"
_SERVICE: Final = (
    f"$ErrorActionPreference = 'Stop'; $service = Get-Service -Name '{SERVICE_NAME}'; "
)
_WAIT: Final = "[TimeSpan]::FromSeconds(20)"
_MISSING: Final = 1060
_SERVICE_SID: Final = re.compile(r"\bS-1-5-80(?:-[0-9]+){5}\b")
_IMAGE_PATH: Final = r"HKLM:\SYSTEM\CurrentControlSet\Services" + "\\" + SERVICE_NAME
_STAGE_IMAGE: Final = re.compile(
    r'(?:"(?P<program>[^"]+)"|(?P<bare>[^" ]+)) --stage (?P<half>[01]) '
    r'--model-dir (?:"(?P<quoted>[^"]+)"|(?P<plain>[^" ]+)) --peer (?P<peer>.*)'
)


class WindowsServiceManager:
    """Register a service-aware stage executable and control its local lifecycle."""

    @staticmethod
    def _system() -> Path | None:
        """The folder of the system's own tools; only Windows names it, in SYSTEMROOT."""
        root = Path(os.environ.get("SYSTEMROOT", ""))
        return root / "System32" if root.is_absolute() else None

    @classmethod
    def here(cls) -> bool:
        """Whether this system has a service manager."""
        return cls._system() is not None

    def exists(self) -> bool:
        """Check registration, distinguishing a missing service from an SCM failure."""
        result = self._run("query", "sc.exe", "query", SERVICE_NAME, missing_ok=True)
        return result.returncode != _MISSING

    def configuration(self) -> RegisteredStage:
        """Read the registered half, peer, model path and program from the service image."""
        match = self._image()
        model = Path(match["quoted"] or match["plain"])
        if not model.is_absolute():
            raise OSError("The Windows Advisor service has a relative model path.")
        program = Path(match["program"] or match["bare"])
        return RegisteredStage(int(match["half"]), match["peer"], model, program)

    def _image(self) -> re.Match[str]:
        result = self._powershell(
            "read configuration of",
            "$ErrorActionPreference = 'Stop'; "
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; "
            f"[Console]::WriteLine((Get-ItemPropertyValue -LiteralPath '{_IMAGE_PATH}' "
            "-Name ImagePath))",
        )
        match = _STAGE_IMAGE.fullmatch(result.stdout.strip())
        if match is None:
            raise OSError("The Windows Advisor service has an unrecognized command line.")
        return match

    @staticmethod
    def check_program(executable: Path) -> None:
        """Refuse a program that the service manager could not start as the stage.

        Raises:
            ValueError: The path is not an absolute one of an `.exe`.
            OSError: There is no such file.
        """
        if not executable.is_absolute() or executable.suffix.lower() != _EXE_SUFFIX:
            raise ValueError("The Advisor stage service executable must be an absolute .exe path.")
        if not executable.is_file():
            raise OSError("The Advisor stage service executable is missing.")

    def install(self, executable: Path, model_dir: Path, half: int, peer: str) -> None:
        """Register the stage for manual startup under its dedicated virtual service account."""
        self.check_program(executable)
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

    def grant_model_access(self, model_dir: Path) -> None:
        """Grant the service account inheritable read and execute on the model directory."""
        self._run(
            "grant model access to",
            "icacls.exe",
            str(model_dir),
            "/grant:r",
            f"{self._account_sid()}:(OI)(CI)RX",
        )

    def _revoke_model_access(self, model_dir: Path) -> None:
        if model_dir.is_dir():
            self._run(
                "revoke model access from",
                "icacls.exe",
                str(model_dir),
                "/remove:g",
                self._account_sid(),
            )

    def _account_sid(self) -> str:
        # A numeric SID works for cleanup even after the registration is gone.
        result = self._run("resolve the account SID for", "sc.exe", "showsid", SERVICE_NAME)
        sid = _SERVICE_SID.search(result.stdout)
        if sid is None:
            raise OSError(f"Could not resolve the account SID for {SERVICE_NAME}.")
        return f"*{sid[0]}"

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

    def uninstall(self, local_model: Path) -> None:
        """Stop the stage, revoke its model grant, and confirm the registration is gone."""
        if self.exists():
            model = self.configuration().model
            self.stop()
            self._revoke_model_access(model)
            self._run("remove", "sc.exe", "delete", SERVICE_NAME, missing_ok=True)
        else:
            self._revoke_model_access(local_model)
        if self.exists():
            raise OSError(f"Windows service {SERVICE_NAME} still exists. Retry removal.")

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
    def _run(
        operation: str, tool: str, *args: str, missing_ok: bool = False
    ) -> subprocess.CompletedProcess[str]:
        try:
            system = WindowsServiceManager._system()
            if system is None:
                raise OSError("SYSTEMROOT must be an absolute path.")
            return subprocess.run(
                [str(system / tool), *args],
                check=True,
                capture_output=True,
                encoding="utf-8",
                errors="replace",
                timeout=30,
            )
        except (OSError, subprocess.SubprocessError) as error:
            code = error.returncode if isinstance(error, subprocess.CalledProcessError) else None
            if missing_ok and isinstance(error, subprocess.CalledProcessError) and code == _MISSING:
                return subprocess.CompletedProcess(error.cmd, code, error.stdout, error.stderr)
            detail = f" (exit {code})" if code is not None else ""
            raise OSError(
                f"Could not {operation} Windows service {SERVICE_NAME}{detail}."
            ) from error
