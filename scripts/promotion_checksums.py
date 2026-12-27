"""Create or compare a canonical SHA256SUMS for a flat release payload directory."""

import argparse
import hashlib
import re
import sys
from pathlib import Path


def manifest(directory: Path) -> bytes:
    lines = []
    for path in sorted(directory.iterdir(), key=lambda item: item.name):
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9._+-]*", path.name):
            raise ValueError(f"unsupported release filename: {path.name!r}")
        if path.name in {"SHA256SUMS", "SHA256SUMS.sig"}:
            raise ValueError(f"keep {path.name} outside the payload directory")
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"expected a nonempty regular file: {path.name}")
        with path.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        lines.append(f"{digest}  {path.name}\n")
    if not lines:
        raise ValueError("empty release payload")
    return "".join(lines).encode("ascii")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("write", "verify"))
    parser.add_argument("payload", type=Path)
    parser.add_argument("checksums", type=Path)
    args = parser.parse_args()
    try:
        actual = manifest(args.payload)
        if args.operation == "write":
            with args.checksums.open("xb") as target:
                target.write(actual)
        elif args.checksums.read_bytes() != actual:
            raise ValueError("payload filenames or SHA-256 digests differ from the proven manifest")
    except (OSError, ValueError) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
