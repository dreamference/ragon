#!/usr/bin/env python3
"""Offline bundle of the opt-in enterprise sign-in suite's images (spec §7, "Disconnected run").

    enterprise_auth_images.py save <folder>     on a box with internet: pull by digest, write
                                                <folder>/enterprise-auth-images.tar and bundle.json
    enterprise_auth_images.py load <folder>     on a box without internet: docker load, then verify
    enterprise_auth_images.py verify [<folder>] check that each pinned image is present and is the pin

`bundle.json` records, next to each pinned digest, the image ID `docker save` wrote, because a
loaded image can lose its RepoDigest. `load` and `verify` accept an image only if its RepoDigest
is the pinned digest or its ID is the recorded one; a different image under the same tag is refused.
The suite itself sets RAGON_KEYCLOAK_BUNDLE=<folder> to use the same check.
"""

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "tests"))

from enterprise_images import docker, has_pinned_digest, inspect, pins, runnable

VERIFY = "verify"
TAR = "enterprise-auth-images.tar"
MANIFEST = "bundle.json"


def say(*words: str) -> None:
    """One line on standard output."""
    sys.stdout.write(" ".join(words) + "\n")


def save(folder: Path) -> int:
    """Pull each pinned image by digest and write the tar and the manifest."""
    folder.mkdir(parents=True, exist_ok=True)
    recorded: dict[str, str] = {}
    for name, pin in pins().items():
        pulled = docker("pull", pin["ref"])
        image = inspect(pin["ref"])
        if pulled.returncode != 0 or image is None or not has_pinned_digest(image, pin["digest"]):
            say(f"{name}: pull of the pinned image failed: {pulled.stderr.strip()[:200]}")
            return 1
        recorded[pin["digest"]] = image["Id"]
    refs = [pin["ref"] for pin in pins().values()]
    done = docker("save", "--output", str(folder / TAR), *refs)
    if done.returncode != 0:
        say("docker save failed:", done.stderr.strip()[:300])
        return 1
    (folder / MANIFEST).write_text(json.dumps({"ids": recorded}, indent=2) + "\n")
    say(f"wrote {folder / TAR} and {folder / MANIFEST}")
    return verify(folder)


def read_ids(folder: Path | None) -> dict[str, str]:
    """The digest -> image ID map of a bundle folder; empty without one."""
    if folder is None or not (folder / MANIFEST).exists():
        return {}
    return json.loads((folder / MANIFEST).read_text())["ids"]


def load(folder: Path) -> int:
    """`docker load` the tar, then verify."""
    done = docker("load", "--input", str(folder / TAR))
    if done.returncode != 0:
        say("docker load failed:", done.stderr.strip()[:300])
        return 1
    return verify(folder)


def verify(folder: Path | None) -> int:
    """Print the state of each pinned image; non-zero when one is missing or is not the pin."""
    ids = read_ids(folder)
    bad = 0
    for name, pin in pins().items():
        found = runnable(name, ids)
        say(
            f"{name}: {'ok ' + found if found else 'MISSING or not the pinned image'}  {pin['digest']}"
        )
        bad += found is None
    return 1 if bad else 0


def main() -> int:
    """Run the action named on the command line; the exit status."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=("save", "load", "verify"))
    parser.add_argument("folder", nargs="?", type=Path)
    args = parser.parse_args()
    if args.action != VERIFY and args.folder is None:
        parser.error(f"{args.action} needs a folder")
    return {"save": save, "load": load, "verify": verify}[args.action](args.folder)


if __name__ == "__main__":
    sys.exit(main())
