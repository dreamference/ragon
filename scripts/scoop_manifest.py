"""Generate the Scoop bucket manifest from the release job's verified SHA256SUMS."""

import json
import re
import sys
from pathlib import Path

TARGETS = {"64bit": "x86_64-pc-windows-msvc", "arm64": "aarch64-pc-windows-msvc"}
COMMANDS = ("ragon", "ragon-search", "ragon-fetch", "ragon-code")
REQUIRED = ("ragon", "codex-code-mode-host")
PROGRAMS = (
    *REQUIRED,
    *COMMANDS[1:],
    "ragon-automation-run-one",
    "codex-windows-sandbox-setup",
    "codex-command-runner",
)
REPOSITORY = "https://github.com/dreamference/ragon"


def manifest(version: str, signed_sums: str) -> dict:
    """Map release assets to their installed executable names and signed hashes."""
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:\.[0-9]+)?", version):
        raise ValueError(f"Scoop requires a stable release version, got {version!r}")

    architecture = {}
    for arch, target in TARGETS.items():
        urls = []
        hashes = []
        rename = []
        shims = []
        for program in PROGRAMS:
            stem = f"{program}-{target}"
            asset = f"{stem}.gz"
            matches = re.findall(rf"^([^\n ]+)  {re.escape(asset)}$", signed_sums, re.MULTILINE)
            if not matches and program not in REQUIRED:
                continue
            if len(matches) != 1 or not re.fullmatch(r"[a-f0-9]{64}", matches[0]):
                raise ValueError(f"Expected exactly one SHA-256 entry for {asset}")

            urls.append(f"{REPOSITORY}/releases/download/v{version}/{asset}")
            hashes.append(matches[0])
            # Scoop extracts the gzip first. Its stored name and download stem agree.
            rename.append(
                f'Rename-Item -LiteralPath "$dir\\{stem}" -NewName "{program}.exe" -ErrorAction Stop'
            )
            if program in COMMANDS:
                shims.append(f"{program}.exe")

        architecture[arch] = {"url": urls, "hash": hashes, "pre_install": rename, "bin": shims}

    return {
        "version": version,
        "description": "Ragon command-line client",
        "homepage": REPOSITORY,
        "license": "AGPL-3.0-or-later",
        "notes": "Use 'scoop update ragon' to update this installation.",
        "architecture": architecture,
    }


if __name__ == "__main__":
    sys.stdout.write(
        json.dumps(manifest(sys.argv[1], Path(sys.argv[2]).read_text(encoding="utf-8")), indent=4)
        + "\n"
    )
