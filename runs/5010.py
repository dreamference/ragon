"""Match a downloaded executable to the hosted provenance checksum list."""

import gzip
import hashlib
from pathlib import Path
import re
import sys


def main(build: Path, subjects: Path, evidence: Path) -> None:
    """Write the selected ELF executable's SHA-256 and print its local path."""
    checksums = {}
    for line in subjects.read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64}) [ *]\./ragon-binaries/(.+)", line)
        if match:
            digest, key = match.groups()
            if key in checksums:
                sys.exit("Duplicate subject in hosted checksums")
            checksums[key] = digest

    for binary in sorted(build.glob("ragon-*-unknown-linux-gnu.gz")):
        if binary.is_symlink() or not binary.is_file():
            continue
        with binary.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        relative = binary.relative_to(build).as_posix()
        if checksums.get(relative) != digest:
            sys.exit(f"Hosted checksum mismatch for {relative}")
        with gzip.open(binary, "rb") as stream:
            if stream.read(4) != b"\x7fELF":
                sys.exit("The attested archive does not hold a Linux executable")
            unpacked = hashlib.sha256(b"\x7fELF")
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                unpacked.update(chunk)
        evidence.with_name("unpacked.sha256").write_text(
            f"{unpacked.hexdigest()}  ragon\n", encoding="utf-8"
        )
        evidence.write_text(f"{digest}  {relative}\n", encoding="utf-8")
        print(binary)
        return
    sys.exit("No ragon Linux archive in ragon-binaries")


if __name__ == "__main__":
    main(*(Path(argument) for argument in sys.argv[1:]))
