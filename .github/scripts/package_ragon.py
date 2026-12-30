"""Packages the installed ragon binaries as release assets: one `.gz` per command and a checksum file.

    python .github/scripts/package_ragon.py <dist-dir>

Reads the binaries CodexBrandedBuilder installed, names each `<command>-<target>.gz` (on Windows
the archive holds `<command>.exe`), and writes `ragon-<target>.sha256sums` covering all of them,
which `ragon update`, install.sh and install.ps1 check every archive against. Optional commands
are packaged when they were built. Used by .github/workflows/windows.yml.
"""

import gzip
import hashlib
import os
import shutil
import sys

from dreamference.runner.codex_branded_builder import EXE_SUFFIX, IS_WINDOWS, CodexBrandedBuilder

REQUIRED = ("ragon", "codex-code-mode-host")
OPTIONAL = ("ragon-search", "ragon-fetch", "ragon-code")
# The update rollback cannot be set up without the first, nor the primary's watchdog without the second,
# the node's supervisor starts the third, the public name commands start the fourth, and the scheduler
# starts the fifth.
WINDOWS_REQUIRED = (
    "ragon-rescue",
    "ragon-primary-watchdog",
    "ragon-telemetry-export",
    "ragon-name",
    "ragon-automation-run-one",
    "ragon-profile",
)
WINDOWS_ONLY = ("codex-windows-sandbox-setup", "codex-command-runner")


def main() -> None:
    dist = sys.argv[1]
    os.makedirs(dist, exist_ok=True)
    target = CodexBrandedBuilder.host_target()
    bin_dir = os.path.dirname(CodexBrandedBuilder.executable_path())
    required = REQUIRED + (WINDOWS_REQUIRED if IS_WINDOWS else ())
    names = required + OPTIONAL + (WINDOWS_ONLY if IS_WINDOWS else ())
    packaged = []
    for name in names:
        binary = os.path.join(bin_dir, name + EXE_SUFFIX)
        if not os.path.isfile(binary):
            if name in required:
                sys.exit(f"missing {binary}")
            print(f"skipping {name}: not built")
            continue
        asset = f"{name}-{target}.gz"
        with open(binary, "rb") as source, gzip.open(os.path.join(dist, asset), "wb", compresslevel=9) as out:
            shutil.copyfileobj(source, out)
        packaged.append(asset)
    with open(os.path.join(dist, f"ragon-{target}.sha256sums"), "w", newline="\n") as sums:
        for asset in packaged:
            with open(os.path.join(dist, asset), "rb") as handle:
                sums.write(f"{hashlib.sha256(handle.read()).hexdigest()}  {asset}\n")
    print("\n".join(sorted(os.listdir(dist))))


if __name__ == "__main__":
    main()
