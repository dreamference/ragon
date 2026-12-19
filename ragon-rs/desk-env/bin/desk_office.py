"""Find, and install on first use with consent, the office suite on macOS and Windows."""

import ctypes
import hashlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Callable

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


def _copy_bounded(source, dest: Path, limit: int) -> None:
    with dest.open("xb") as output:
        remaining = limit
        while block := source.read(min(1 << 20, remaining + 1)):
            if len(block) > remaining:
                raise ValueError("The installer exceeds its pinned size limit.")
            output.write(block)
            remaining -= len(block)


def _download(url: str, dest: Path, limit: int) -> None:
    import urllib.request

    if not url.startswith("https://"):
        raise ValueError("The installer address must be https.")
    with urllib.request.urlopen(url, timeout=30) as response:
        if not response.geturl().startswith("https://"):
            raise ValueError("The installer address must be https.")
        _copy_bounded(response, dest, limit)


def _stage_local(source: Path, dest: Path, limit: int) -> None:
    before = source.lstat()
    if not stat.S_ISREG(before.st_mode) or before.st_size > limit:
        raise ValueError("The installer must be a regular file within the size limit.")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(source, flags), "rb") as stream:
        if not os.path.samestat(before, os.fstat(stream.fileno())):
            raise ValueError("The installer was replaced.")
        _copy_bounded(stream, dest, limit)


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def install(
    pins: dict,
    *,
    platform: str,
    machine: str,
    home: Path,
    env: dict[str, str],
    consent: bool,
    airgapped: bool,
    installer: Path | None = None,
    fetch: Callable[[str, Path], None] | None = None,
    run: Callable[[list[str]], int] = lambda argv: subprocess.run(argv, check=False).returncode,
    out=sys.stderr,
) -> int:
    """Install the suite per user. Exit 0 done, 2 not installed by choice, 1 failed."""
    entry = pins.get("targets", {}).get(target(platform, machine) or "")
    if entry is None:
        print("Ragon installs LibreOffice itself only on macOS and Windows.", file=out)
        return 1
    if installer is None and airgapped:
        print(AIRGAPPED, file=out)
        return 2
    expected = entry.get("sha256")
    if not expected or (installer is None and not entry.get("url")):
        print(UNPINNED, file=out)
        return 1
    if not consent:
        print(CONSENT.format(size=pins.get("approx_size_mb", 300), source=pins.get("source")), file=out)
        print(DECLINED, file=out)
        return 2
    with tempfile.TemporaryDirectory(prefix="ragon-office-setup-") as scratch:
        file = Path(scratch) / f"installer.{entry['kind']}"
        limit = pins.get("max_bytes")
        if type(limit) is not int or limit <= 0:
            print("No installer size limit is pinned.", file=out)
            return 1
        try:
            if installer is not None:
                _stage_local(installer, file, limit)
            elif fetch is None:
                _download(entry["url"], file, limit)
            else:
                fetch(entry["url"], file)
            if not stat.S_ISREG(file.lstat().st_mode) or file.stat().st_size > limit or sha256_of(file) != expected:
                raise ValueError("The installer does not match its pinned checksum or size.")
        except (OSError, ValueError) as error:
            print(f"{error} Nothing was installed.", file=out)
            return 1
        if entry["kind"] == "dmg":
            return _install_dmg(file, home, Path(scratch), run, out)
        return _install_msi(file, env, run, out)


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
        with tempfile.TemporaryDirectory(prefix=".ragon-office-", dir=target_dir) as staging:
            staged = Path(staging) / "LibreOffice.app"
            shutil.copytree(app, staged, symlinks=True)
            final = target_dir / "LibreOffice.app"
            if final.is_symlink():
                raise OSError("The installed application is a symbolic link.")
            if final.exists():
                _swap_apps(staged, final)
            else:
                os.rename(staged, final)
    except OSError as error:
        print(f"Could not install LibreOffice: {error}", file=out)
        return 1
    finally:
        run(["hdiutil", "detach", str(mount), "-force"])
    return 0


def _swap_apps(staged: Path, installed: Path) -> None:
    """Atomically exchange two directories on macOS, leaving both intact on failure."""
    swap = getattr(ctypes.CDLL(None, use_errno=True), "renamex_np", None)
    if swap is None:
        raise OSError("Atomic application replacement is unavailable.")
    swap.argtypes = [ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint]
    swap.restype = ctypes.c_int
    if swap(os.fsencode(staged), os.fsencode(installed), 0x00000002):  # RENAME_SWAP
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))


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
