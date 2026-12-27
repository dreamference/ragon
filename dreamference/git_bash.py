"""The `bash` that runs a script: on Windows Git's, never the WSL launcher."""

import os
import shutil
from collections.abc import Sequence
from pathlib import Path, PureWindowsPath
from typing import Final

from dreamference.bash_not_found_error import BashNotFoundError

WINDOWS_OS: Final[str] = "nt"
BASH: Final[str] = "bash"
# Where Windows keeps a `bash.exe` that only starts WSL, the Store's execution alias included.
WSL_FOLDERS: Final = frozenset({"system32", "sysnative", "syswow64", "windowsapps"})
NO_BASH: Final[str] = (
    "no bash was found that can run it: install Git for Windows and put its cmd folder on PATH "
    "(the bash.exe of Windows itself only starts WSL)"
)


class GitBash:
    """Names the `bash` to start, for the product and its tests."""

    @classmethod
    def executable(cls) -> str:
        """Finds `bash` on PATH, or beside Git for Windows when only `git.exe` is on PATH.

        Returns:
            str: The full path on Windows; else `bash`, also when none is found.

        Raises:
            BashNotFoundError: On Windows none was found, or only the WSL launcher.
        """
        found = shutil.which("bash")
        # `System32\bash.exe` is the WSL launcher: with no Linux distribution it fails every
        # command, and a bare `bash` finds it first on Windows (CreateProcess looks in System32
        # before PATH). Git for Windows' own bash is used then, and by full path.
        launcher = found is not None and PureWindowsPath(found).parent.name.lower() in WSL_FOLDERS
        if found and not launcher:
            return found if os.name == WINDOWS_OS else "bash"
        git_exe = shutil.which("git")
        if git_exe:
            root = Path(git_exe).resolve().parents[1]
            for candidate in (root / "bin" / "bash.exe", root / "usr" / "bin" / "bash.exe"):
                if candidate.is_file():
                    return str(candidate)
        if os.name == WINDOWS_OS:
            raise BashNotFoundError(NO_BASH)
        return "bash"

    @classmethod
    def command(cls, argv: Sequence[str]) -> list[str]:
        """`argv` with a bare `bash` as its program replaced by the one to start.

        Args:
            argv (Sequence[str]): A command line.

        Returns:
            list[str]: The command line to run; any other program is left as named.

        Raises:
            BashNotFoundError: It needs `bash`, and Windows has none that can run it.
        """
        if argv and argv[0] == BASH:
            return [cls.executable(), *argv[1:]]
        return list(argv)
