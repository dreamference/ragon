#!/usr/bin/env python3
"""Put the Windows runner's cached vcpkg checkout at the voice manifest's baseline."""

import argparse
import os
import shutil
import stat
import subprocess
from collections.abc import Callable
from pathlib import Path

URL = "https://github.com/microsoft/vcpkg.git"


def move_to(folder: Path, baseline: str) -> None:
    """Fetch and check out the baseline, putting back any file a stopped checkout left out.

    Args:
        folder (Path): The checkout.
        baseline (str): The commit to check out.
    """
    # Both folders are named, so a broken .git never sends git to a repository further up.
    git = ["git", f"--git-dir={folder / '.git'}", f"--work-tree={folder}"]
    subprocess.run([*git, "fetch", "--quiet", "origin"], check=True)
    subprocess.run([*git, "checkout", "--quiet", "--force", "--detach", baseline], check=True)


def writable_again(remove: Callable[[str], None], path: str, _: object) -> None:
    """Retry a removal after clearing read-only, which Windows sets on git's object files.

    Args:
        remove (Callable[[str], None]): The removal that failed.
        path (str): What it failed on.
        _ (object): The error, unused.
    """
    os.chmod(path, stat.S_IWRITE)
    remove(path)


def update(folder: Path, url: str, baseline: str) -> None:
    """Put the checkout at the baseline, cloning again when it cannot be moved there.

    A run stopped in a clone or checkout, or a left index.lock, ends here in a new clone.

    Args:
        folder (Path): The cache folder of this checkout; the only folder ever deleted.
        url (str): Where to clone from.
        baseline (str): The commit to check out.
    """
    if (folder / ".git").exists():
        try:
            move_to(folder, baseline)
            return
        except subprocess.CalledProcessError as error:
            print(f"The cached vcpkg checkout failed ({error}); cloning it again.", flush=True)
    if folder.exists():
        shutil.rmtree(folder, onerror=writable_again)
    subprocess.run(["git", "clone", "--quiet", url, str(folder)], check=True)
    move_to(folder, baseline)


def main() -> None:
    """Read the arguments and update the checkout."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dir", type=Path, required=True)
    parser.add_argument("--url", default=URL)
    parser.add_argument("--baseline", required=True)
    args = parser.parse_args()
    update(args.dir, args.url, args.baseline)


if __name__ == "__main__":
    main()
