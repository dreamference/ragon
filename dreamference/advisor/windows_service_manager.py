"""Manage the local Windows Advisor stage through the Service Control Manager."""

import ctypes
import os
import re
import shutil
import subprocess
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.advisor.registered_stage import RegisteredStage
from dreamference.advisor.windows_access_list import WindowsAccessList

SERVICE_NAME: Final = "RagonAdvisor"
DISPLAY_NAME: Final = "Ragon Advisor stage"
SETUP_ID: Final = re.compile(r"[0-9a-f]{32}")
_OWN_NAME: Final = re.compile(rf"{DISPLAY_NAME} ({SETUP_ID.pattern})")
SERVICE_ACCOUNT: Final = rf"NT SERVICE\{SERVICE_NAME}"
_RUNNING: Final = "Running"
_START: Final = re.compile(r"[0-9]+ ([0-9]+|-)")  # "-": the system did not say the time
_SERVICE: Final = (
    f"$ErrorActionPreference = 'Stop'; $service = Get-Service -Name '{SERVICE_NAME}'; "
)
PAIR_FOLDER: Final = "pair"
LINK_FOLDER: Final = "link"
RUN_FOLDER: Final = "run"
_FOLDERS: Final = (PAIR_FOLDER, LINK_FOLDER, RUN_FOLDER)
_NODE: Final = Path("Ragon", "current")
_HOST: Final = Path("bin", "ragon.exe")
_ENGINE: Final = Path("engine", "ragon-advisor-packed.exe")
LINK_RULE: Final = "Ragon-Advisor-Link"
_OWN: Final = "own"
_WAIT: Final = "[TimeSpan]::FromSeconds(20)"
_STARTED: Final = (  # at most five seconds: with the wait below less than `_run` allows
    "for ($i = 0; $i -lt 25 -and $service.Status -eq 'StartPending'; $i++) "
    "{ Start-Sleep -Milliseconds 200; $service.Refresh() }; "
)
_MISSING: Final = 1060
_MAX_PATH: Final = 260
_SERVICE_SID: Final = re.compile(r"\bS-1-5-80(?:-[0-9]+){5}\b")
_SID: Final = re.compile(r"S-1(?:-[0-9]+)+")
_IMAGE_PATH: Final = r"HKLM:\SYSTEM\CurrentControlSet\Services" + "\\" + SERVICE_NAME
_STAGE_IMAGE: Final = re.compile(
    r'(?:"(?P<program>[^"]+)"|(?P<bare>[^" ]+)) node advisor-stage --stage [01] '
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
            OSError: The caller is no administrator, or the folder is a link or another account's.
        """
        folder = cls.machine_path()
        folder.mkdir(exist_ok=True)
        cls()._own(folder)  # before the access list: a link or another account's folder is refused
        WindowsAccessList.close(folder)
        return folder

    def folder(self, name: str, sid: str, rights: str) -> Path:
        """A folder in the box's Advisor folder, for administrators, the system and the account `sid`.

        Who may open it is set before the caller writes anything in it. The folder above stays closed
        to the account that is granted this one: Windows lets it pass through to what it may open.

        Raises:
            OSError: The folder, or the one above, is a link or another account's, or its access
                could not be set.
        """
        above = self.machine_folder()
        folder = above / name
        folder.mkdir(exist_ok=True)
        for each in (above, folder):
            self._own(each)
        self._set_access(folder, lambda: WindowsAccessList.close(folder, sid, rights))
        return folder

    @staticmethod
    def _set_access(path: Path, change: Callable[[], None]) -> None:
        """Says of a change that failed which file or folder it was for."""
        try:
            change()
        except OSError as error:
            raise OSError(f"Could not set who may open the files of {path}: {error}") from error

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
    def node_folder() -> Path:
        """Where the installer keeps this box's Ragon node: only administrators write there.

        The registry names it; a variable would be the caller's own.
        """
        import winreg

        key = r"SOFTWARE\Microsoft\Windows\CurrentVersion"
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, key) as opened:  # type: ignore[attr-defined]
            return Path(winreg.QueryValueEx(opened, "ProgramFilesDir")[0]) / _NODE  # type: ignore[attr-defined]

    def programs(self) -> tuple[Path, Path]:
        """The program that the service manager starts, and the engine's stage program it runs.

        Raises:
            OSError: This box's Ragon node does not have both.
        """
        host, engine = self.node_folder() / _HOST, self.node_folder() / _ENGINE
        for program in (host, engine):
            if not program.is_file():
                raise OSError(
                    f"The Advisor needs {program}, which the native Ragon node of this box installs "
                    "and this one does not have. Install or update the node, then run the setup again."
                )
        return host, engine

    def install(self, host: Path, model_dir: Path, half: int, peer: str, setup_id: str) -> None:
        """Register the stage for manual startup under its dedicated virtual service account.

        The display name carries the setup's id, so the service never exists without it.
        """
        words = [str(host), "node", "advisor-stage", "--stage", str(half)]
        words += ["--model-dir", str(model_dir.resolve()), "--peer", peer]
        self._run(
            "install",
            "sc.exe",
            "create",
            SERVICE_NAME,
            "binPath=",
            subprocess.list2cmdline(words),
            "start=",
            "demand",
            "obj=",
            SERVICE_ACCOUNT,
            "DisplayName=",
            f"{DISPLAY_NAME} {setup_id}",
        )

    def grant(self, path: Path) -> None:
        """Lets the service's account read and write one file, beside what the file inherits."""
        self._set_access(path, lambda: WindowsAccessList.grant_file(path, self.sid()))

    def open_link_port(self, engine: Path, port: int) -> None:
        """Lets the other half reach this box's stage: that program on that port, never on a public network."""
        self.close_link_port()
        program = str(engine).replace("'", "''")
        self._powershell(
            "open the port of",
            f"$ErrorActionPreference = 'Stop'; New-NetFirewallRule -Name '{LINK_RULE}' "
            f"-DisplayName '{LINK_RULE}' -Direction Inbound -Action Allow -Protocol TCP "
            f"-LocalPort {port} -Program '{program}' -Profile Private,Domain | Out-Null",
        )

    def close_link_port(self) -> None:
        """Takes that permission back; fine when there is none."""
        self._powershell(
            "close the port of",
            "$ErrorActionPreference = 'Stop'; "
            f"Get-NetFirewallRule | Where-Object Name -EQ '{LINK_RULE}' | Remove-NetFirewallRule",
        )

    def check_model_access(self, model_dir: Path) -> None:
        """Refuses a model folder whose access list has a part of what setup grants there.

        Raises:
            OSError: It has, or the list could not be read.
        """
        if model_dir.is_dir():
            self._model_access(lambda: WindowsAccessList.check_read(model_dir, self.sid()))

    def grant_model_access(self, model_dir: Path) -> None:
        """Lets the service's account read the model folder, beside every entry that is there."""
        self._model_access(lambda: WindowsAccessList.grant_read(model_dir, self.sid()))

    @staticmethod
    def _model_access(step: Callable[[], None]) -> None:
        """Says of a step that failed what it was for."""
        try:
            step()
        except OSError as error:
            raise OSError(f"Could not grant model access to {SERVICE_NAME}: {error}") from error

    def _revoke_model_access(self, model_dir: Path) -> Path | None:
        """Takes back what setup granted, also when the service is gone.

        Returns:
            Path | None: The model folder, if another entry of it still allows the account something.
        """
        try:
            stays = model_dir.is_dir() and WindowsAccessList.revoke_read(model_dir, self.sid())
            return model_dir if stays else None
        except OSError as error:
            raise OSError(
                f"Could not revoke model access from {SERVICE_NAME} on {model_dir}: {error}"
            ) from error

    def sid(self) -> str:
        """The SID of the service's own account; it follows from the service's name, registered or not.

        Raises:
            OSError: The service manager did not name it.
        """
        result = self._run("resolve the account SID for", "sc.exe", "showsid", SERVICE_NAME)
        sid = _SERVICE_SID.search(result.stdout)
        if sid is None:
            raise OSError(f"Could not resolve the account SID for {SERVICE_NAME}.")
        return sid[0]

    def sid_of(self, account: str) -> str:
        """The SID of another account of this box.

        Raises:
            OSError: The box has no such account.
        """
        result = self._powershell(
            f"find the account {account} for the",
            "$ErrorActionPreference = 'Stop'; [Console]::WriteLine((New-Object "
            f"Security.Principal.NTAccount('{account}')).Translate("
            "[Security.Principal.SecurityIdentifier]).Value)",
        )
        sid = result.stdout.strip()
        if _SID.fullmatch(sid) is None:
            raise OSError(f"Windows did not name the SID of the account {account}.")
        return sid

    def start(self) -> None:
        """Start the installed stage and wait until SCM reports it running."""
        self._transition("start", "Start", _RUNNING)

    def stop(self) -> None:
        """Stop the installed stage and wait until SCM reports it stopped.

        A service that is still starting takes no stop, so its start is waited for first.
        """
        self._transition("stop", "Stop", "Stopped", _STARTED)

    def restart(self) -> None:
        """Wait for stop to complete before starting the stage again."""
        self.stop()
        self.start()

    def offers(self) -> bool:
        """Whether this box has files that answer its paired nodes about the Advisor.

        Raises:
            PermissionError: Only an administrator can tell.
        """
        return self.has_folders((PAIR_FOLDER,))

    def has_folders(self, folders: tuple[str, ...] = _FOLDERS) -> bool:
        """Whether one of the folders that `withdraw` deletes is here.

        Raises:
            PermissionError: Only an administrator can tell.
        """
        return any((self.machine_path() / name).is_dir() for name in folders)

    def lost(self) -> bool:
        """Whether a stage was set up on this box whose service somebody else deleted since."""
        return not self.exists() and (self.machine_path() / LINK_FOLDER).is_dir()

    def uninstall(self, setup: RegisteredStage, *, granted: bool = True) -> Path | None:
        """Stop the stage, delete its service, and only then revoke its model grant.

        A service that is still registered can be started again and needs the grant. A removal that
        ended after the deletion is completed by the next, which finds the grant without the service.

        Args:
            setup: The registration that ends. One that another setup made since is left alone.
            granted: False when the setup that ends had granted nothing yet; no access is revoked then.

        Returns:
            Path | None: The model folder, if another entry of it still allows the account something.

        Raises:
            OSError: A step failed; none after it was done.
        """
        model = setup.model
        if self.exists():
            found = self.configuration()
            own = bool(setup.setup_id) and found.setup_id == setup.setup_id
            if setup.setup_id is not None and not own:
                return None
            self.stop()
            model = found.model
            self._delete()
        stays = self._revoke_model_access(model) if granted else None
        self.close_link_port()
        self.withdraw(_FOLDERS)
        return stays

    def _delete(self) -> None:
        """Deletes the service, and asks Windows whether it is gone.

        Raises:
            OSError: Windows refused, still has the service, as while a program holds it open, or did
                not answer.
        """
        try:
            self._run("remove", "sc.exe", "delete", SERVICE_NAME, missing_ok=True)
            if self.exists():
                raise OSError(
                    f"Windows service {SERVICE_NAME} still exists; a program may hold it open."
                )
        except OSError as error:
            raise OSError(
                f"{error} Its access to the model folder was left as it was. Retry removal."
            ) from error

    def withdraw(self, folders: tuple[str, ...] = (PAIR_FOLDER,)) -> None:
        """Deletes the pair's files of this box; without the offer it answers no node about the Advisor.

        Raises:
            OSError: A file could not be deleted.
        """
        above = self.machine_path()
        for name in folders:
            if (above / name).is_dir():
                shutil.rmtree(above / name)

    @staticmethod
    def since_boot() -> int:
        """Milliseconds since the machine started, which nobody can correct as they can the wall clock."""
        ticks = ctypes.WinDLL("kernel32").GetTickCount64  # type: ignore[attr-defined]
        ticks.restype = ctypes.c_uint64
        return int(ticks())

    def running_start(self) -> str:
        """Which start of the service runs, as `this_start` in advisor_stage.rs says it; "" for none.

        It is the process id and the process's creation time in units of 100 ns. Windows gives the id
        of a process that ended to a later one, but not with the same creation time. The system may
        refuse that time to who is no administrator, who may not read the report either: the time is
        then left out, so the service is known to run and no report counts.

        Raises:
            OSError: The service manager did not say.
        """
        result = self._powershell(
            "check health of",
            "$ErrorActionPreference = 'Stop'; $service = Get-CimInstance -ClassName Win32_Service "
            f"-Filter 'Name=''{SERVICE_NAME}'''; "
            f"if ($service.State -eq '{_RUNNING}') {{ "
            "$process = Get-Process -Id $service.ProcessId -ErrorAction SilentlyContinue; "
            "if ($process) { $began = try { $process.StartTime.ToFileTimeUtc() } catch { '-' }; "
            "[Console]::WriteLine('{0} {1}', $process.Id, $began) } }",
        )
        said = result.stdout.strip()
        if said and not _START.fullmatch(said):
            raise OSError(f"Could not read the start of Windows service {SERVICE_NAME}.")
        return said

    def _transition(self, operation: str, verb: str, target: str, first: str = "") -> None:
        pending = f"{verb}Pending"
        self._powershell(
            operation,
            _SERVICE
            + first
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
