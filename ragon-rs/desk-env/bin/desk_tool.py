"""Dispatch desk commands from the relocatable runtime."""

import os
import re
import subprocess
import sys
import sysconfig
import tempfile
from pathlib import Path

BIN = Path(__file__).resolve().parent
ROOT = BIN.parent
WINDOWS = os.name == "nt"
PYTHON = ROOT / ("python/python.exe" if WINDOWS else "python/bin/python3")
NODE = ROOT / ("node/node.exe" if WINDOWS else "node/bin/node")

# The native and shell launchers use -I -S. Only these bundle directories
# can contribute code to the shims, and no .pth file is executed here.
sys.path.insert(0, str(BIN))
SITES = list(dict.fromkeys(Path(sysconfig.get_path(key)) for key in ("purelib", "platlib")))
sys.path.extend(map(str, SITES))
EXTRA = ROOT / "extra"

import toml_reader  # noqa: E402
from desk_limits import (  # noqa: E402
    CONVERSION_SECONDS,
    GIB,
    apply_address_limit,
    conversion_lock,
    handle_termination,
    run_conversion,
    scope_for,
    size_bytes,
)
from desk_packages import REFUSAL, node_entrypoint, node_package, python_packages  # noqa: E402
from desk_pdf import PDF_COMMANDS  # noqa: E402

NO_OFFICE = "LibreOffice is not installed. Ask the user to run `ragon desk setup --office`."
OFFICE_PROFILE = """<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry">
<item oor:path="/org.openoffice.Office.Common/Security/Scripting">
<prop oor:name="MacroSecurityLevel" oor:op="fuse"><value>3</value></prop>
</item>
<item oor:path="/org.openoffice.Office.Writer/Content/Update">
<prop oor:name="Link" oor:op="fuse"><value>0</value></prop>
</item>
<item oor:path="/org.openoffice.Office.Calc/Content/Update">
<prop oor:name="Link" oor:op="fuse"><value>0</value></prop>
</item>
</oor:items>
"""
CALC_RECALC = """<item oor:path="/org.openoffice.Office.Calc/Formula/Load">
<prop oor:name="OOXMLRecalcMode" oor:op="fuse"><value>0</value></prop>
</item>
"""


def execute(command: list[str], env: dict[str, str] | None = None) -> int:
    """Replace the POSIX shim, or wait for the real command on Windows."""
    env = os.environ.copy() if env is None else env
    if not WINDOWS:
        os.execve(command[0], command, env)
    return subprocess.run(command, env=env, check=False).returncode


def _announce_unenforced_cap() -> None:
    """Say that a requested cap does not hold: macOS enforces no address-space limit."""
    if sys.platform == "darwin":
        print(
            "python: macOS cannot enforce a memory cap; running without a limit.",
            file=sys.stderr,
        )


def python_cap(args: list[str]) -> tuple[int | None, list[str]]:
    """Read the launcher option or configured size and honor the Linux node default."""
    homes = [Path.home()]
    if ROOT.parent.name == ".ragon":
        homes.append(ROOT.parent.parent)
    node = sys.platform == "linux" and any(
        (home / ".config" / "dreamference" / "node-id").is_file() for home in homes
    )
    if args and args[0].startswith("--memory-cap="):
        cap = size_bytes(args[0].partition("=")[2])
        _announce_unenforced_cap()
        args = args[1:]
    elif args[:1] == ["--memory-cap"]:
        if len(args) < 2:
            raise ValueError("--memory-cap needs a size.")
        cap = size_bytes(args[1])
        _announce_unenforced_cap()
        args = args[2:]
    else:
        try:
            cap = size_bytes((ROOT / "memory-cap").read_text(encoding="ascii"))
        except FileNotFoundError:
            cap = None
    if node:
        cap = 4 * GIB if cap is None else min(cap, 4 * GIB)
    return cap, args


def _worker(*args: str) -> list[str]:
    return [str(PYTHON), "-I", "-S", "-B", str(Path(__file__).resolve()), *args]


def _module_invocation(args: list[str]) -> tuple[str, list[str]] | None:
    # Parse interpreter flags only, stopping at a command, script, stdin or module.
    tokens = iter(args)
    for token in tokens:
        if token == "--check-hash-based-pycs":
            next(tokens, None)
            continue
        if token.startswith("--check-hash-based-pycs="):
            continue
        if token == "-" or token.startswith("--") or not token.startswith("-"):
            break
        for offset, flag in enumerate(token[1:], 2):
            attached = token[offset:]
            if flag == "m":
                return attached or next(tokens, ""), list(tokens)
            if flag in "WX":
                if not attached:
                    next(tokens, None)
                break
            if flag not in "bBdEiIOPqRsSuvx":
                return None
    return None


def launch_python(args: list[str]) -> int:
    """Start the desk interpreter with the configured memory budget."""
    cap, args = python_cap(args)
    if invocation := _module_invocation(args):
        module, module_args = invocation
        if module in {"pip", "pip.__main__"}:
            return install_check("pip", module_args)
        if module.startswith(("pip.", "ensurepip.")) or module == "ensurepip":
            print(REFUSAL, file=sys.stderr)
            return 1
    env = os.environ.copy()
    if EXTRA.is_dir():
        env["PYTHONPATH"] = os.pathsep.join(
            path for path in (str(EXTRA), env.get("PYTHONPATH")) if path
        )
    command = [str(PYTHON), *args]
    if cap is not None:
        scope = scope_for(cap)
        command = [*scope, *command] if scope else _worker("_exec", str(cap), *command)
    return execute(command, env)


def native_command(*names: str) -> Path | None:
    """Find an installed binary while skipping the wrappers and relative PATH entries."""
    for entry in os.get_exec_path():
        directory = Path(entry)
        if not directory.is_absolute() or directory.resolve() == BIN:
            continue
        for name in names:
            filename = directory / (f"{name}.exe" if WINDOWS else name)
            if filename.is_file() and os.access(filename, os.X_OK):
                resolved = filename.resolve()
                if not resolved.is_relative_to(BIN):
                    return filename
    return None


def docs_command() -> Path | None:
    """Resolve ragon-docs from RAGON_DOCS_BIN or the install directory, never PATH."""
    if "RAGON_DOCS_BIN" in os.environ:
        configured = os.environ["RAGON_DOCS_BIN"]
        candidate = Path(configured) if configured else None
    else:
        # As the launcher: on Windows the profile folder, not the HOME a shell such as Git Bash sets.
        first, second = ("USERPROFILE", "HOME") if WINDOWS else ("HOME", "USERPROFILE")
        home = os.environ.get(first) or os.environ.get(second)
        name = "ragon-docs.exe" if WINDOWS else "ragon-docs"
        candidate = (
            Path(home) / ".local" / "share" / "dreamference" / "ragon" / "bin" / name
            if home
            else None
        )
    return (
        candidate.absolute()
        if candidate is not None and candidate.is_file() and os.access(candidate, os.X_OK)
        else None
    )


def extended_office_discovery() -> bool:
    """Read the opt-in from the configuration beside the Desk runtime."""
    try:
        with (ROOT.parent / "config.toml").open("rb") as stream:
            features = toml_reader.load(stream).get("features")
    except (OSError, ValueError):
        return False
    return isinstance(features, dict) and features.get("desk_office") is True


def local_office_root(base: str) -> bool:
    """Check that an opt-in Windows search root is a local absolute path."""
    return Path(base).is_absolute() and not base.startswith(("//", r"\\"))


def windows_office_candidates() -> list[Path]:
    """Find the Windows layouts in precedence order."""
    extended = extended_office_discovery()
    candidates = [ROOT / "office/program/soffice.exe"] if extended else []
    for folder in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"):
        if (
            (base := os.environ.get(folder))
            and Path(base).is_absolute()
            and (not extended or local_office_root(base))
        ):
            candidates.append(Path(base) / "LibreOffice/program/soffice.exe")
    if extended:
        if (local := os.environ.get("LOCALAPPDATA")) and local_office_root(local):
            candidates.append(Path(local) / "Programs/LibreOffice/program/soffice.exe")
        candidates.append(Path(r"C:\Program Files\LibreOffice\program\soffice.exe"))
    return candidates


def office_command() -> Path | None:
    """Resolve the installed office suite for the current host."""
    candidates = [ROOT / "office" / ("soffice.exe" if WINDOWS else "soffice")]
    if sys.platform == "linux":
        candidates.append(ROOT / "office" / "LibreOffice.AppImage")
    elif sys.platform == "darwin":
        if extended_office_discovery():
            candidates.append(ROOT / "office/LibreOffice.app/Contents/MacOS/soffice")
        candidates.extend(
            directory / "LibreOffice.app" / "Contents" / "MacOS" / "soffice"
            for directory in (Path.home() / "Applications", Path("/Applications"))
        )
    elif WINDOWS:
        candidates.extend(windows_office_candidates())
    found = next(
        (path for path in candidates if path.is_file() and os.access(path, os.X_OK)), None
    ) or native_command("soffice", "libreoffice")
    if WINDOWS and found is not None:
        # soffice.exe is a GUI program: --version and --help open a dialog that never closes
        # in a headless session, and conversions print nothing. soffice.com beside it is the
        # console launcher LibreOffice ships for command lines; it waits and forwards output.
        console = found.with_suffix(".com")
        if console.is_file():
            return console
    return found


OFFICE_FLAGS = {
    "--headless",
    "--invisible",
    "--norestore",
    "--nolockcheck",
    "--nodefault",
    "--nologo",
    "--nofirststartwizard",
    "--version",
    "--help",
}
OFFICE_VALUES = {"--convert-to", "--outdir"}
OFFICE_FILTER = "--infilter="
URI_SCHEME = re.compile(r"[a-zA-Z][a-zA-Z0-9+.-]*:")


def _local_office_args(args: list[str]) -> list[str]:
    result = []
    pending = None
    for arg in args:
        if arg.lower().startswith("-env:") and pending is None:
            continue
        if pending == "--convert-to" and re.match(r"[a-zA-Z0-9]+(?::|$)", arg):
            result.append(arg)
        elif pending is None and (arg in OFFICE_FLAGS or arg.startswith(OFFICE_FILTER)):
            result.append(arg)
        elif pending is None and arg in OFFICE_VALUES:
            pending = arg
            result.append(arg)
            continue
        elif (
            pending is None
            and not WINDOWS
            and not arg.startswith("--")
            and Path(arg).name == arg
            and (arg.startswith("-") or URI_SCHEME.match(arg))
            and Path(arg).is_file()
        ):
            # Pass a literal local path, so LibreOffice cannot interpret it as an option or URI.
            result.append(f"./{arg}")
        elif (pending == "--outdir" or pending is None) and not arg.startswith("-"):
            remote_path = arg.startswith(("//", "\\"))
            windows_drive = WINDOWS and re.match(r"[a-zA-Z]:[\\/]", arg)
            if remote_path or (URI_SCHEME.match(arg) and not windows_drive):
                raise ValueError("LibreOffice needs a local file or output directory.")
            result.append(arg)
        else:
            raise ValueError("Unsupported LibreOffice conversion option.")
        pending = None
    if pending is not None:
        raise ValueError("A LibreOffice conversion option is missing its value.")
    return result


def convert(name: str, args: list[str], *, recalculate: bool = False) -> int:
    """Serialize and bound native conversions and library fallbacks alike."""
    if name == "soffice":
        native = office_command()
        if native is None:
            print(NO_OFFICE, file=sys.stderr)
            return 127
    else:
        native = native_command(name)

    with handle_termination(), conversion_lock(ROOT / ".conversion.lock") as lock_fd:
        scope = scope_for(GIB, CONVERSION_SECONDS)
        if name == "soffice":
            with tempfile.TemporaryDirectory(
                prefix="ragon-office-", ignore_cleanup_errors=True
            ) as directory:
                profile = Path(directory) / "profile"
                user = profile / "user"
                user.mkdir(parents=True)
                profile_xml = (
                    OFFICE_PROFILE.replace("</oor:items>", CALC_RECALC + "</oor:items>")
                    if recalculate
                    else OFFICE_PROFILE
                )
                (user / "registrymodifications.xcu").write_text(profile_xml, encoding="utf-8")
                office_args = _local_office_args(args)
                command = [
                    str(native),
                    f"-env:UserInstallation={profile.as_uri()}",
                    "--headless",
                    *office_args,
                ]
                bounded = [*scope, *command] if scope else _worker("_exec", str(GIB), *command)
                return run_conversion(
                    bounded,
                    {**os.environ, "TMPDIR": directory},
                    lock_fd=lock_fd,
                    cleanup_dir=Path(directory),
                )
        if native is not None:
            command = [str(native), *args]
            bounded = [*scope, *command] if scope else _worker("_exec", str(GIB), *command)
        else:
            bounded = [*scope, *_worker("_pdf", "0" if scope else str(GIB), name, *args)]
        return run_conversion(bounded, lock_fd=lock_fd)


def install_check(name: str, args: list[str]) -> int:
    """Acknowledge supported local install requests without invoking installers."""
    if name == "pip" and args[:1] == ["install"]:
        satisfied = python_packages(args[1:], [*SITES, EXTRA])
    elif name == "uv" and args[:2] == ["pip", "install"]:
        satisfied = python_packages(args[2:], [*SITES, EXTRA])
    elif name == "npm" and NODE.is_file() and args[:1] == ["install"] and args[1:]:
        modules = ROOT / "node" / "node_modules"
        satisfied = ["up to date"] if all(node_package(arg, modules) for arg in args[1:]) else None
    else:
        satisfied = None
    if satisfied is None:
        print(REFUSAL, file=sys.stderr)
        return 1
    print("\n".join(satisfied))
    return 0


def launch_node(name: str, args: list[str]) -> int:
    """Run the bundled Node runtime with the desk package lookup path."""
    if not NODE.is_file():
        print("The desk Node pack is not installed.", file=sys.stderr)
        return 127
    modules = ROOT / "node" / "node_modules"
    if name == "npx":
        script = node_entrypoint(args[0], modules) if args else None
        if script is None:
            print(REFUSAL, file=sys.stderr)
            return 1
        args = [str(script), *args[1:]]
    return execute([str(NODE), *args], {**os.environ, "NODE_PATH": str(modules)})


def _apply_limit(cap: int) -> None:
    if cap and WINDOWS:
        from desk_windows import enter_job

        enter_job(cap)
    elif cap:
        apply_address_limit(cap)


def _utf8_output() -> None:
    """Write the report as UTF-8: under -I Windows ignores PYTHONUTF8 and a pipe gets the ANSI code page."""
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            reconfigure(encoding="utf-8", errors="replace")


def main(name: str, args: list[str]) -> int:
    """Dispatch a known alias or the private bounded worker."""
    if name in {"_exec", "_pdf", "_inspect", "_preview"}:
        _apply_limit(int(args[0]))
        if name == "_pdf":
            from desk_pdf import run

            return run(args[1], args[2:])
        if name in {"_inspect", "_preview"}:
            from desk_check_formats import worker

            return worker(name, args[1:])
        return execute(args[1:])
    if name == "check":
        from desk_check import check

        _utf8_output()

        return check(args, root=ROOT, worker_command=_worker, docs_command=docs_command())
    if name == "_check_office":
        return convert("soffice", args[1:], recalculate=args[0] == "xlsx")
    if name in {"python", "python3"}:
        return launch_python(args)
    if name in {"pip", "uv", "npm"}:
        return install_check(name, args)
    if name in {"node", "npx"}:
        return launch_node(name, args)
    if name == "soffice" or name in PDF_COMMANDS:
        return convert(name, args)
    return 127


if __name__ == "__main__":
    try:
        alias, *argv = sys.argv[1:]
        sys.exit(main(alias, argv))
    except FileNotFoundError as error:
        print(f"Desk tools: {error}", file=sys.stderr)
        sys.exit(127)
    except (OSError, ValueError, ImportError) as error:
        print(f"Desk tools: {error}", file=sys.stderr)
        sys.exit(1)
