"""Find, and install on first use with consent, the office suite on macOS and Windows."""

import contextlib
import hashlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path
from typing import Callable

CONSENT = (
    "To check how your file looks, Ragon needs LibreOffice (about {size} MB, free software) "
    "from {source}. Install it now?"
)
AIRGAPPED = (
    "LibreOffice is not installed and /airgapped is on. "
    "Use an installer file you already have to install LibreOffice yourself, then run `ragon desk setup --office` again."
)
DECLINED = "LibreOffice was not installed. The check runs without rendering."
UNPINNED = "This platform has no pinned LibreOffice installer yet. Install LibreOffice yourself."
MAC_SOFFICE = Path("LibreOffice.app/Contents/MacOS/soffice")
WIN_SOFFICE = Path("program/soffice.exe")


def target(platform: str, machine: str) -> str | None:
    """Name the release target of a host, as the desk bundle names it."""
    if machine.lower() not in {"arm64", "aarch64", "x86_64", "amd64"}:
        return None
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
            if (base := env.get(variable)) and Path(base).is_absolute():
                found.append(Path(base) / sub / WIN_SOFFICE)
    elif platform == "linux":
        found.append(root / "office/LibreOffice.AppImage")
    return found


# Room for a supported installer, including one delivered without Content-Length.
MAX_INSTALLER_BYTES = 1024 * 1024 * 1024


def copy_installer(source, destination: Path) -> None:
    remaining = MAX_INSTALLER_BYTES
    with destination.open("xb") as output:
        while block := source.read(min(1 << 20, remaining + 1)):
            if len(block) > remaining:
                raise ValueError("LibreOffice installer exceeds the size limit.")
            output.write(block)
            remaining -= len(block)


def download(url: str, destination: Path) -> None:
    import urllib.request

    class HttpsRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            if not newurl.startswith("https://"):
                raise ValueError("The installer redirect must use https.")
            return super().redirect_request(req, fp, code, msg, headers, newurl)

    if not url.startswith("https://"):
        raise ValueError("The installer address must use https.")
    with urllib.request.build_opener(HttpsRedirect()).open(url, timeout=60) as response:
        copy_installer(response, destination)


def snapshot(local: Path, destination: Path) -> None:
    before = local.lstat()
    if not stat.S_ISREG(before.st_mode):
        raise ValueError("Expected a regular installer file.")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0) | getattr(os, "O_BINARY", 0)
    with os.fdopen(os.open(local, flags), "rb") as source:
        if not os.path.samestat(before, os.fstat(source.fileno())):
            raise ValueError("Installer file changed while opening it.")
        copy_installer(source, destination)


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
        try:
            if installer is not None:
                snapshot(installer, file)
            elif fetch is not None:
                fetch(entry["url"], file)
            else:
                raise ValueError("No downloader is available.")
            if file.stat().st_size > MAX_INSTALLER_BYTES:
                raise ValueError("LibreOffice installer exceeds the size limit.")
            with file.open("rb") as source:
                checksum = hashlib.sha256()
                for block in iter(lambda: source.read(1 << 20), b""):
                    checksum.update(block)
            if checksum.hexdigest() != expected:
                raise ValueError("The installer does not match its pinned checksum.")
        except (OSError, ValueError) as error:
            print(f"{error} Nothing was installed.", file=out)
            return 1
        if entry["kind"] == "dmg":
            return _install_dmg(file, home, Path(scratch), run, out)
        return _install_msi(file, env, run, out)


def _install_dmg(file: Path, home: Path, scratch: Path, run, out) -> int:
    mount = scratch.resolve() / "mount"
    mount.mkdir()
    if run(["hdiutil", "attach", "-nobrowse", "-readonly", "-noverify", "-mountpoint", str(mount), str(file)]):
        print("Could not open the LibreOffice disk image.", file=out)
        return 1
    try:
        app = mount / "LibreOffice.app"
        binary = mount / MAC_SOFFICE
        if app.is_symlink() or not binary.resolve().is_relative_to(app) or not binary.is_file() or not os.access(binary, os.X_OK):
            print("The disk image does not contain a usable LibreOffice.app.", file=out)
            return 1
        try:
            _promote_app(app, home / "Applications")
        except (OSError, subprocess.SubprocessError) as error:
            print(f"Could not install LibreOffice.app: {error}", file=out)
            return 1
    finally:
        run(["hdiutil", "detach", str(mount), "-force"])
    return 0


def _swap_app(staging: int, applications: int) -> None:
    # Darwin renameatx_np with RENAME_SWAP replaces both directory entries in one operation.
    import ctypes

    swap = ctypes.CDLL(None, use_errno=True).renameatx_np
    name = b"LibreOffice.app"
    if swap(staging, name, applications, name, 0x2):
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def _promote_app(app: Path, target: Path) -> None:
    import fcntl

    target.mkdir(parents=True, exist_ok=True)
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    name = "LibreOffice.app"
    with contextlib.ExitStack() as cleanup:
        applications = os.open(target, flags)
        cleanup.callback(os.close, applications)
        fcntl.flock(applications, fcntl.LOCK_EX)
        stage = ".ragon-office-" + uuid.uuid4().hex
        os.mkdir(stage, mode=0o700, dir_fd=applications)
        cleanup.callback(shutil.rmtree, stage, dir_fd=applications)
        staging = os.open(stage, flags, dir_fd=applications)
        cleanup.callback(os.close, staging)
        # Pin the copy's working directory too. Renaming Applications cannot redirect the copy.
        subprocess.run(
            [sys.executable, "-I", "-S", "-c",
             "import os, shutil, sys; os.fchdir(int(sys.argv[1])); "
             "shutil.copytree(sys.argv[2], 'LibreOffice.app', symlinks=True)",
             str(staging), str(app)],
            pass_fds=(staging,), check=True,
        )
        try:
            current = os.stat(name, dir_fd=applications, follow_symlinks=False)
        except FileNotFoundError:
            os.rename(name, name, src_dir_fd=staging, dst_dir_fd=applications)
        else:
            if not stat.S_ISDIR(current.st_mode):
                raise OSError("Existing LibreOffice.app is not an application directory.")
            _swap_app(staging, applications)


def _install_msi(file: Path, env: dict[str, str], run, out) -> int:
    base = env.get("LOCALAPPDATA")
    if not base or not Path(base).is_absolute():
        print("Could not find the per-user program folder.", file=out)
        return 1
    where = str(Path(base) / "Programs" / "LibreOffice")
    argv = ["msiexec", "/i", str(file), "/qn", "/norestore", f"INSTALLLOCATION={where}",
            "ALLUSERS=2", "MSIINSTALLPERUSER=1", "REGISTER_ALL_MSO_TYPES=0", "ADDLOCAL=ALL"]
    if run(argv):
        print("The LibreOffice installer failed.", file=out)
        return 1
    return 0
