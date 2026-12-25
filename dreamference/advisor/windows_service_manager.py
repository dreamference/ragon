"""Manage the local Windows Advisor stage through the Service Control Manager."""

import ctypes
import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import Final

from dreamference.advisor.registered_stage import RegisteredStage

SERVICE_NAME: Final = "RagonAdvisor"
DISPLAY_NAME: Final = "Ragon Advisor stage"
SETUP_ID: Final = re.compile(r"[0-9a-f]{32}")
_OWN_NAME: Final = re.compile(rf"{DISPLAY_NAME} ({SETUP_ID.pattern})")
SERVICE_ACCOUNT: Final = rf"NT SERVICE\{SERVICE_NAME}"
_RUNNING: Final = "Running"
_EXE_SUFFIX: Final = ".exe"
_SERVICE: Final = (
    f"$ErrorActionPreference = 'Stop'; $service = Get-Service -Name '{SERVICE_NAME}'; "
)
PAIR_FOLDER: Final = "pair"
_FOLDERS: Final = (PAIR_FOLDER,)
_OWN: Final = "own"
_CLOSED: Final = ("*S-1-5-18:(OI)(CI)F", "*S-1-5-32-544:(OI)(CI)F")
_WAIT: Final = "[TimeSpan]::FromSeconds(20)"
_MISSING: Final = 1060
_MAX_PATH: Final = 260
_SERVICE_SID: Final = re.compile(r"\bS-1-5-80(?:-[0-9]+){5}\b")
_IMAGE_PATH: Final = r"HKLM:\SYSTEM\CurrentControlSet\Services" + "\\" + SERVICE_NAME
_STAGE_IMAGE: Final = re.compile(
    r'(?:"(?P<program>[^"]+)"|(?P<bare>[^" ]+)) --stage [01] '
    r'--model-dir (?:"(?P<quoted>[^"]+)"|(?P<plain>[^" ]+)) --peer .*'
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

    @staticmethod
    def machine_path() -> Path:
        """Where the box's Advisor folder is, made or not.

        It is in the Windows folder, which the system names and where only administrators may create
        anything. No environment variable has a say, for that is the caller's own.
        """
        name = ctypes.create_unicode_buffer(_MAX_PATH)
        kernel = ctypes.WinDLL("kernel32")  # type: ignore[attr-defined]
        if not kernel.GetSystemWindowsDirectoryW(name, _MAX_PATH):
            raise OSError("The system did not name the Windows folder.")
        return Path(name.value) / SERVICE_NAME

    @classmethod
    def machine_folder(cls) -> Path:
        """The box's Advisor folder, which only administrators and the system can open.

        Raises:
            OSError: The caller is no administrator.
        """
        from dreamference.node.service_key import set_windows_acl

        folder = cls.machine_path()
        folder.mkdir(exist_ok=True)
        set_windows_acl(folder, administrators_only=True)
        return folder

    def folder(self, name: str, *grants: str) -> Path:
        """A folder in the box's Advisor folder, for administrators, the system and `grants`.

        Who may open it is set before the caller writes anything in it. The folder above stays closed
        to every account that is granted this one: Windows lets it pass through to what it may open.

        Raises:
            OSError: The folder, or the one above, is a link or another account's, or its access
                could not be set.
        """
        above = self.machine_folder()
        folder = above / name
        folder.mkdir(exist_ok=True)
        for each in (above, folder):
            self._own(each)
        # What an earlier setup granted goes; what is inherited then is the administrators' alone.
        self._run("set who may open the files of", "icacls.exe", str(folder), "/reset")
        granted = [word for grant in (*_CLOSED, *grants) for word in ("/grant:r", grant)]
        self._run(
            "set who may open the files of",
            "icacls.exe",
            str(folder),
            "/inheritance:r",
            *granted,
        )
        return folder

    def _own(self, folder: Path) -> None:
        """Refuses a folder that leads elsewhere, or that no administrator of this box made."""
        name = str(folder).replace("'", "''")
        result = self._powershell(
            "check the folder of",
            f"$ErrorActionPreference = 'Stop'; $item = Get-Item -Force -LiteralPath '{name}'; "
            "$me = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value; "
            f"$owner = (Get-Acl -LiteralPath '{name}').GetOwner("
            "[Security.Principal.SecurityIdentifier]).Value; "
            "if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) "
            "{ [Console]::WriteLine('link') } "
            "elseif (@('S-1-5-18', 'S-1-5-32-544', $me) -contains $owner) "
            f"{{ [Console]::WriteLine('{_OWN}') }} else {{ [Console]::WriteLine('other') }}",
        )
        if result.stdout.strip() != _OWN:
            raise OSError(
                f"The folder {folder} is a link or belongs to another account, so nothing was "
                "written there. Remove it as an administrator and run the setup again."
            )

    def configuration(self) -> RegisteredStage:
        """Read the setup's id from the display name, and the model path and program from the image."""
        image, name = self._registration()
        match = _STAGE_IMAGE.fullmatch(image)
        if match is None:
            raise OSError("The Windows Advisor service has an unrecognized command line.")
        model = Path(match["quoted"] or match["plain"])
        if not model.is_absolute():
            raise OSError("The Windows Advisor service has a relative model path.")
        program = Path(match["program"] or match["bare"])
        own = _OWN_NAME.fullmatch(name)
        return RegisteredStage(own[1] if own else "", model, program)

    def _registration(self) -> tuple[str, str]:
        """The command line and the display name, as they are stored.

        A missing display name is "", as none proves. Only the end of each output line goes: a name
        with a space or a line too many is not the one that setup wrote.
        """
        result = self._powershell(
            "read configuration of",
            "$ErrorActionPreference = 'Stop'; "
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; "
            f"[Console]::WriteLine((Get-ItemPropertyValue -LiteralPath '{_IMAGE_PATH}' "
            "-Name ImagePath)); "
            f"[Console]::WriteLine((Get-ItemProperty -LiteralPath '{_IMAGE_PATH}').DisplayName)",
        )
        image, _, name = result.stdout.replace("\r\n", "\n").partition("\n")
        return image, name.removesuffix("\n")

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

    def install(
        self, executable: Path, model_dir: Path, half: int, peer: str, setup_id: str
    ) -> None:
        """Register the stage for manual startup under its dedicated virtual service account.

        The display name carries the setup's id, so the service never exists without it.
        """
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
            f"{DISPLAY_NAME} {setup_id}",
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

    def uninstall(self, setup: RegisteredStage) -> None:
        """Stop the stage, revoke its model grant, and confirm the registration is gone.

        Args:
            setup: The registration that ends. One that another setup made since is left alone.
        """
        if self.exists():
            found = self.configuration()
            own = bool(setup.setup_id) and found.setup_id == setup.setup_id
            if setup.setup_id is not None and not own:
                return
            self.stop()
            self._revoke_model_access(found.model)
            self._run("remove", "sc.exe", "delete", SERVICE_NAME, missing_ok=True)
        else:
            self._revoke_model_access(setup.model)
        if self.exists():
            raise OSError(f"Windows service {SERVICE_NAME} still exists. Retry removal.")
        self.withdraw()

    def withdraw(self) -> None:
        """Deletes the pair's files of this box, so that it answers no other node about the Advisor.

        Raises:
            OSError: A file could not be deleted.
        """
        above = self.machine_path()
        for name in _FOLDERS:
            if (above / name).is_dir():
                shutil.rmtree(above / name)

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
