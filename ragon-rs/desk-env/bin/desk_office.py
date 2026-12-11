"""Find, and install on first use with consent, the office suite on macOS and Windows."""

import hashlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from contextlib import ExitStack, contextmanager
from pathlib import Path
from typing import BinaryIO, Callable, Iterator

CONSENT = (
    "To check how your file looks, Ragon needs LibreOffice (about {size} MB, free software) "
    "from {source}. Install it now?"
)
AIRGAPPED = (
    "LibreOffice is not installed and /airgapped is on. "
    "Run `ragon desk setup --office` with an installer file you already have to install it without the internet."
)
DECLINED = "LibreOffice was not installed. The check runs without rendering."
UNPINNED = "This platform has no pinned LibreOffice installer yet. Install LibreOffice yourself."
MAC_SOFFICE = Path("LibreOffice.app/Contents/MacOS/soffice")
WIN_SOFFICE = Path("program/soffice.exe")


def target(platform: str, machine: str) -> str | None:
    """Name the release target of a host, as the desk bundle names it."""
    arm = machine.lower() in {"arm64", "aarch64"}
    if platform == "darwin":
        return "aarch64-apple-darwin" if arm else "x86_64-apple-darwin"
    if platform in {"win32", "nt"}:
        return "aarch64-pc-windows-msvc" if arm else "x86_64-pc-windows-msvc"
    return None


def candidates(root: Path, platform: str, env: dict[str, str], home: Path | None) -> list[Path]:
    """Every place an installed suite can be, the packed copy first."""
    found = [root / "office" / ("soffice.exe" if platform == "win32" else "soffice")]
    if platform == "darwin":
        found.append(root / "office" / MAC_SOFFICE)
        found += [d / MAC_SOFFICE for d in (home and home / "Applications", Path("/Applications")) if d]
    elif platform == "win32":
        found.append(root / "office" / WIN_SOFFICE)
        for variable, sub in (
            ("LOCALAPPDATA", "Programs/LibreOffice"),
            ("ProgramFiles", "LibreOffice"),
            ("ProgramFiles(x86)", "LibreOffice"),
            ("LOCALAPPDATA", "LibreOffice"),
        ):
            if base := env.get(variable):
                found.append(Path(base) / sub / WIN_SOFFICE)
    return found


# Bound both local files and streamed downloads, including responses without Content-Length.
MAX_INSTALLER_BYTES = 1024**3


@contextmanager
def _open_local(path: Path) -> Iterator[BinaryIO]:
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode) or getattr(before, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError("Choose a regular installer file.")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        if not os.path.samestat(before, os.fstat(stream.fileno())):
            raise ValueError("The selected installer file changed.")
        yield stream


def _verify(stream: BinaryIO, expected: str, dest: BinaryIO | None = None) -> None:
    digest = hashlib.sha256()
    remaining = MAX_INSTALLER_BYTES
    while block := stream.read(min(1 << 20, remaining + 1)):
        remaining -= len(block)
        if remaining < 0:
            raise ValueError("The installer exceeds the size limit.")
        digest.update(block)
        if dest is not None:
            dest.write(block)
    if digest.hexdigest() != expected:
        raise ValueError("The installer does not match its pinned checksum.")


def install(
    pins: dict,
    *,
    platform: str,
    machine: str,
    home: Path,
    env: dict[str, str],
    airgapped: bool,
    installer: Path | None = None,
    fetch: Callable[[str], BinaryIO] | None = None,
    run: Callable[[list[str]], int] = lambda argv: subprocess.run(argv, check=False).returncode,
    input_stream=None,
    out=None,
) -> int:
    """Confirm the selected, pinned source at the terminal before installing it per user."""
    out = sys.stderr if out is None else out
    input_stream = sys.stdin if input_stream is None else input_stream
    entry = pins.get("targets", {}).get(target(platform, machine) or "")
    if entry is None:
        print("Ragon installs LibreOffice itself only on macOS and Windows.", file=out)
        return 1
    if installer is None and airgapped:
        print(AIRGAPPED, file=out)
        return 2
    expected = entry.get("sha256")
    url = entry.get("url") or ""
    if not expected or (installer is None and not url.startswith("https://")):
        print(UNPINNED, file=out)
        return 1
    if not input_stream.isatty() or not out.isatty():
        print("Office setup needs your confirmation at a terminal.", file=out)
        return 2
    try:
        with ExitStack() as stack:
            source = url
            local = None
            if installer is not None:
                local = stack.enter_context(_open_local(installer))
                _verify(local, expected)
                local.seek(0)
                name = str(installer.absolute())
                source = f"local installer {name if name.isprintable() else ascii(name)}"
            prompt = CONSENT.format(size=pins.get("approx_size_mb", 300), source=source)
            print(prompt, "[y/N] ", end="", flush=True, file=out)
            answer = input_stream.readline(16)
            if not answer.endswith("\n") or answer.strip().lower() not in {"y", "yes"}:
                print(DECLINED, file=out)
                return 2
            if local is None:
                if fetch is None:
                    raise ValueError("No downloader is available.")
                stream = stack.enter_context(fetch(url))
            else:
                stream = local
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="ragon-office-setup-")))
            file = scratch / f"installer.{entry['kind']}"
            with file.open("xb") as dest:
                _verify(stream, expected, dest)
            if entry["kind"] == "dmg":
                return _install_dmg(file, home, scratch, run, out)
            return _install_msi(file, env, run, out)
    except (OSError, ValueError) as error:
        print(f"Office setup failed: {error}", file=out)
        return 1


def _install_dmg(file: Path, home: Path, scratch: Path, run, out) -> int:
    mount = scratch / "mount"
    mount.mkdir()
    if run(["hdiutil", "attach", "-nobrowse", "-readonly", "-noverify", "-mountpoint", str(mount), str(file)]):
        print("Could not open the LibreOffice disk image.", file=out)
        return 1
    try:
        app = mount / "LibreOffice.app"
        if not app.is_dir():
            print("The disk image does not contain LibreOffice.app.", file=out)
            return 1
        target_dir = home / "Applications"
        target_dir.mkdir(parents=True, exist_ok=True)
        staged = target_dir / ".LibreOffice.app.ragon-new"
        shutil.rmtree(staged, ignore_errors=True)
        shutil.copytree(app, staged, symlinks=True)
        final = target_dir / "LibreOffice.app"
        shutil.rmtree(final, ignore_errors=True)
        os.replace(staged, final)
    finally:
        run(["hdiutil", "detach", str(mount), "-force"])
    return 0


def _install_msi(file: Path, env: dict[str, str], run, out) -> int:
    base = env.get("LOCALAPPDATA")
    if not base:
        print("Could not find the per-user program folder.", file=out)
        return 1
    where = str(Path(base) / "Programs" / "LibreOffice")
    argv = ["msiexec", "/i", str(file), "/qn", "/norestore", f"INSTALLLOCATION={where}",
            "ALLUSERS=2", "MSIINSTALLPERUSER=1", "REGISTER_ALL_MSO_TYPES=0", "ADDLOCAL=ALL"]
    if run(argv):
        print("The LibreOffice installer failed.", file=out)
        return 1
    return 0
