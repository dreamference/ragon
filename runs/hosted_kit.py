"""Unpack the uploaded client of a build into a kit for the run scripts.

    python3 runs/hosted_kit.py <uploaded folder> <target> <new kit folder> <platform>

CANDIDATE names the commit that the client was made from. Every archive is checked against the build's own sums.
"""

from __future__ import annotations

import gzip
import hashlib
import json
import os
import sys
from pathlib import Path


def main() -> None:
    """Check, unpack into bin/ and write the manifest."""
    source, target, kit, platform = Path(sys.argv[1]), sys.argv[2], Path(sys.argv[3]), sys.argv[4]
    programs = kit / "bin"
    programs.mkdir(parents=True)
    sums = (source / f"ragon-{target}.sha256sums").read_text(encoding="utf-8").splitlines()
    for line in sums:
        digest, name = line.split(maxsplit=1)
        packed = (source / name.lstrip("*")).read_bytes()
        if hashlib.sha256(packed).hexdigest() != digest:
            sys.exit(f"{name} is not the file that the build made")
        suffix = ".exe" if platform == "windows" else ""
        program = programs / (name.lstrip("*").removesuffix(f"-{target}.gz") + suffix)
        program.write_bytes(gzip.decompress(packed))
        program.chmod(0o755)
        print(program.name)
    manifest = {"head": os.environ["CANDIDATE"], "platform": platform}
    (kit / "manifest.json").write_text(json.dumps(manifest) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
