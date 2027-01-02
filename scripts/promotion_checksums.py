"""Write, compare or expand the SHA256SUMS of a release.

A program `<name>-<target>.gz` is not in SHA256SUMS: the target's own list,
`ragon-<target>.sha256sums`, names it, and SHA256SUMS names that list. So the signature still covers
it, and SHA256SUMS stays at or below LIMIT: the ssh-keygen of Windows never returns for a longer
file, and the published installers wait for it without end (tracker #5356).

    write PAYLOAD SHA256SUMS     write it, or stop when it would be over LIMIT
    verify PAYLOAD SHA256SUMS    compare it with the files
    full PAYLOAD SHA256SUMS      print it with the programs of the target lists it names
"""

import argparse
import hashlib
import re
import sys
from collections.abc import Iterable
from pathlib import Path

LIMIT = 8192
SUMS = "SHA256SUMS"
TARGET_LIST = re.compile(
    r"ragon-((?:aarch64|x86_64)-(?:apple-darwin|pc-windows-msvc|unknown-linux-gnu))\.sha256sums"
)
LINE = re.compile(r"([0-9a-f]{64}) [ *](\S+)")


def _entries(text: str) -> list[tuple[str, str]]:
    """The (name, digest) of each line of a checksum list."""
    return [(m[2], m[1]) for m in map(LINE.fullmatch, text.splitlines()) if m]


def _programs(target_list: Path) -> dict[str, str]:
    """The programs a target's own list names; its other lines stay in SHA256SUMS too."""
    target = TARGET_LIST.fullmatch(target_list.name)[1]
    programs: dict[str, str] = {}
    for name, digest in _entries(target_list.read_text(encoding="utf-8")):
        if name.endswith(f"-{target}.gz") and programs.setdefault(name, digest) != digest:
            raise ValueError(f"{target_list.name} has two digests for {name}")
    return programs


def _digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def manifest(directory: Path) -> bytes:
    """The SHA256SUMS of every file below ``directory``."""
    digests: dict[str, str] = {}
    listed: dict[str, tuple[str, str]] = {}
    paths = (p for p in directory.rglob("*") if p.is_symlink() or not p.is_dir())
    for path in sorted(paths, key=lambda item: item.name):
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+-]*", path.name):
            raise ValueError(f"unsupported release filename: {path.name!r}")
        if path.name in {SUMS, f"{SUMS}.sig", f"{SUMS}.digest", f"{SUMS}.digest.sig"}:
            raise ValueError(f"keep {path.name} outside the payload directory")
        if path.name in digests:
            raise ValueError(f"two files are named {path.name}")
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"expected a nonempty regular file: {path.name}")
        digests[path.name] = _digest(path)
        if TARGET_LIST.fullmatch(path.name):
            listed |= {name: (path.name, digest) for name, digest in _programs(path).items()}
    if not digests:
        raise ValueError("empty release payload")
    for name, (source, digest) in listed.items():
        if digests.get(name) != digest:
            raise ValueError(f"{source} does not match the release's {name}")
    lines = [f"{digest}  {name}\n" for name, digest in digests.items() if name not in listed]
    data = "".join(lines).encode("ascii")
    if len(data) > LIMIT:
        raise ValueError(
            f"{SUMS} would be {len(data)} bytes. Above {LIMIT} every signed install on Windows "
            "hangs: name some of the files in another list that it covers."
        )
    return data


def full(files: Iterable[Path], sums: str) -> str:
    """``sums`` with the programs of the target lists it names, which are among ``files``.

    A release from before 0.9.12 names its programs in both; each is printed once.
    """
    digests = dict(_entries(sums))
    lists = {p.name: p for p in files if TARGET_LIST.fullmatch(p.name) and p.is_file()}
    lines = [sums if sums.endswith("\n") else f"{sums}\n"]
    for name in [name for name in digests if TARGET_LIST.fullmatch(name)]:
        path = lists.get(name)
        if path is None:
            raise ValueError(f"{SUMS} lists {name}, which is not among the files")
        if hashlib.sha256(path.read_bytes()).hexdigest() != digests[name]:
            raise ValueError(f"{SUMS} has a different digest for {name}")
        for program, digest in _programs(path).items():
            if program not in digests:
                lines.append(f"{digest}  {program}\n")
            elif digests[program] != digest:
                raise ValueError(f"{SUMS} and {name} have different digests for {program}")
    return "".join(lines)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("operation", choices=("write", "verify", "full"))
    parser.add_argument("payload", type=Path)
    parser.add_argument("checksums", type=Path)
    args = parser.parse_args()
    try:
        if args.operation == "full":
            text = full(args.payload.rglob("*"), args.checksums.read_text(encoding="utf-8"))
            sys.stdout.buffer.write(text.encode())
            return
        actual = manifest(args.payload)
        if args.operation == "write":
            with args.checksums.open("xb") as target:
                target.write(actual)
        elif args.checksums.read_bytes() != actual:
            raise ValueError("payload filenames or SHA-256 digests differ from the proven manifest")
    except (OSError, ValueError) as error:
        sys.exit(f"::error::{error}")


if __name__ == "__main__":
    main()
