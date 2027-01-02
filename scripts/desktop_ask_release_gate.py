#!/usr/bin/env python3
"""No release without the desktop app's Ask proof on the very package it sends out (tracker #6896).

    desktop_ask_release_gate.py check [--artifacts DIR]   the receipt fits this version and commit, and DIR's package
    desktop_ask_release_gate.py take --artifacts DIR      replace DIR's packages by those of the rehearsal it names
    desktop_ask_release_gate.py record --version V --run ID --deb FILE --out FILE -- COMMAND...

No hosted runner has the model, so the proof (`runs/6896.sh`) runs on a box, on the Linux desktop
package of a rehearsal: a Release run with `draft`, which publishes nothing. `record` runs that proof
and writes one line, which the repository variable DESKTOP_ASK_RELEASE_RECEIPT then holds:

    DESKTOP_ASK_RELEASE_RECEIPT PASS issue=6896 version=V head=SHA run=ID arch=amd64 sha256=HEX

Two builds of one commit are not the same file, so a release does not send its own build of the
package out: `take` fetches the rehearsal's from its artifact `release-candidate`, which no other run
has, and the last `check` before publication compares the
outgoing file with the receipt. The commit is GITHUB_SHA, the one the run is of, wherever the branch is.

Exit 0: proven. Exit 1: anything else, with the reason. Nothing lets a release pass without it.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path
from typing import Final, NamedTuple

RECEIPT_VARIABLE: Final = "DESKTOP_ASK_RELEASE_RECEIPT"
ISSUE: Final = "6896"
# The workflow whose run a receipt may name.
REHEARSAL_WORKFLOW: Final = ".github/workflows/release.yml"
# What only a rehearsal (`draft`) keeps with its run; every other Release run has the build's artifacts alone.
REHEARSAL_ARTIFACT: Final = "release-candidate"
# Where the proof finds the package under test (runs/6896.sh).
PACKAGE_VARIABLE: Final = "RAGON_RELEASE_DEB"
RECEIPT: Final = re.compile(
    rf"{RECEIPT_VARIABLE} PASS issue={ISSUE} version=(?P<version>\S+) head=(?P<head>[0-9a-f]{{40}}) "
    r"run=(?P<run>[1-9][0-9]*) arch=(?P<arch>amd64|arm64) sha256=(?P<sha256>[0-9a-f]{64})"
)
TAKE: Final = "take"
RECORD: Final = "record"
PACKAGE: Final = re.compile(r"ragon_(?P<version>[^_]+)_(?P<arch>amd64|arm64)\.deb")


class GateError(Exception):
    """The release may not go out; the message is the reason."""


class Receipt(NamedTuple):
    """What a passing proof says: the release, its commit, the rehearsal and the package it ran on."""

    version: str
    head: str
    run: str
    arch: str
    sha256: str


def plain(version: str) -> str:
    """A version as package file names spell it on the host: one sign for `-`, `~` and `.`."""
    return re.sub(r"[-~]", ".", version)


def digest(path: Path) -> str:
    """The SHA-256 of a file."""
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def read_receipt(text: str | None, version: str, head: str) -> Receipt:
    """The receipt, when it is a PASS for this version and commit.

    Raises:
        GateError: It is missing, malformed, not a PASS or for something else.
    """
    found = RECEIPT.fullmatch((text or "").strip())
    if not found:
        raise GateError(
            f"{RECEIPT_VARIABLE} holds no passing receipt of issue {ISSUE}: rehearse this commit with "
            "`draft`, run the proof on that run's package and set it (docs/dev/release-runbook.md)"
        )
    receipt = Receipt(**found.groupdict())
    if receipt.version != version or receipt.head != head:
        raise GateError(
            f"{RECEIPT_VARIABLE} is for {receipt.version} at {receipt.head}, not for {version} at {head}"
        )
    return receipt


def architecture(package: Path, version: str) -> str:
    """The architecture a desktop package's file name gives.

    Raises:
        GateError: The file is not a desktop package of this version.
    """
    name = PACKAGE.fullmatch(package.name)
    if not name or plain(name["version"]) != plain(version):
        raise GateError(f"{package.name} is not a desktop package of {version}")
    return name["arch"]


def packages(folder: Path, version: str) -> dict[str, Path]:
    """The Linux desktop packages below a folder, by architecture.

    Raises:
        GateError: There is none, two of one architecture, or one of another version.
    """
    found: dict[str, Path] = {}
    for path in sorted(folder.rglob("ragon_*.deb")):
        arch = architecture(path, version)
        if arch in found:
            raise GateError(f"two desktop packages for {arch} below {folder}")
        found[arch] = path
    if not found:
        raise GateError(f"no desktop package below {folder}")
    return found


def require_digest(receipt: Receipt, found: dict[str, Path]) -> None:
    """Refuse a set of packages without the proven one, by its SHA-256."""
    path = found.get(receipt.arch)
    if path is None:
        raise GateError(f"no {receipt.arch} desktop package, the one that was proven")
    actual = digest(path)
    if actual != receipt.sha256:
        raise GateError(f"{path.name} has sha256 {actual}, but the proof ran on {receipt.sha256}")


def require_rehearsal(repo: str, receipt: Receipt) -> None:
    """Refuse a run that is not a finished, green Release run of this repository on the commit."""
    answer = subprocess.run(
        ["gh", "api", f"repos/{repo}/actions/runs/{receipt.run}"],
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    ).stdout
    run = json.loads(answer)
    expected = {
        "repository": repo,
        "event": "workflow_dispatch",
        "workflow": REHEARSAL_WORKFLOW,
        "commit": receipt.head,
        "conclusion": "success",
    }
    actual = {
        "repository": (run.get("head_repository") or {}).get("full_name"),
        "event": run.get("event"),
        "workflow": str(run.get("path")).partition("@")[0],
        "commit": run.get("head_sha"),
        "conclusion": run.get("conclusion"),
    }
    wrong = [f"{key} {actual[key]}" for key, value in expected.items() if actual[key] != value]
    if wrong:
        raise GateError(f"run {receipt.run} is no rehearsal of this release: {', '.join(wrong)}")


def take(receipt: Receipt, repo: str, artifacts: Path) -> None:
    """Replace every outgoing desktop package by the rehearsal's; checks all of them before the first write."""
    require_rehearsal(repo, receipt)
    ours = packages(artifacts, receipt.version)
    with tempfile.TemporaryDirectory() as scratch:
        subprocess.run(
            [
                *("gh", "run", "download", receipt.run, "--repo", repo),
                *("--name", REHEARSAL_ARTIFACT, "--dir", scratch),
            ],
            check=True,
        )
        theirs = packages(Path(scratch), receipt.version)
        if theirs.keys() != ours.keys():
            raise GateError(
                f"the rehearsal built {', '.join(sorted(theirs))} and this run {', '.join(sorted(ours))}"
            )
        require_digest(receipt, theirs)
        for arch, path in theirs.items():
            shutil.copyfile(path, ours[arch])
            sys.stdout.write(
                f"{ours[arch].name}: run {receipt.run}'s, sha256 {digest(ours[arch])}\n"
            )


def passed(last: str, head: str) -> bool:
    """Whether the proof's last line is its PASS line for this commit."""
    line = rf"RUN-RESULT issue={ISSUE} result=PASS platform=\S+ head={re.escape(head)} needs=model"
    return re.fullmatch(line, last.rstrip("\n")) is not None


def record(version: str, run: str, package: Path, out: Path, command: Sequence[str]) -> None:
    """Run the proof on a copy of the package and write the receipt once it has passed.

    The copy is what the proof gets and what the receipt names, so a package replaced meanwhile
    changes neither. An interrupted or failed proof leaves no receipt, not even an older one.
    """
    out.unlink(missing_ok=True)
    head = os.environ.get("RUN_HEAD", "")
    arch = architecture(package, version)
    with tempfile.TemporaryDirectory() as scratch:
        copy = Path(scratch) / package.name
        shutil.copyfile(package, copy)
        sha256 = digest(copy)
        proof = subprocess.Popen(
            command,
            env={**os.environ, PACKAGE_VARIABLE: str(copy)},
            stdout=subprocess.PIPE,
            text=True,
        )
        last = ""
        assert proof.stdout is not None
        for line in proof.stdout:
            sys.stdout.write(line)
            last = line
        if proof.wait() != 0 or not passed(last, head):
            raise GateError(f"the proof did not pass (exit {proof.returncode})")
        if digest(copy) != sha256:
            raise GateError("the package under test changed during the proof")
    line = (
        f"{RECEIPT_VARIABLE} PASS issue={ISSUE} version={version} head={head} "
        f"run={run} arch={arch} sha256={sha256}"
    )
    read_receipt(line, version, head)
    with tempfile.NamedTemporaryFile("w", dir=out.parent, delete=False) as file:
        file.write(line + "\n")
    Path(file.name).replace(out)


def arguments(argv: Sequence[str] | None) -> argparse.Namespace:
    """The command line."""
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("check").add_argument("--artifacts", type=Path)
    commands.add_parser(TAKE).add_argument("--artifacts", type=Path, required=True)
    recording = commands.add_parser(RECORD)
    recording.add_argument("--version", required=True)
    recording.add_argument("--run", required=True)
    recording.add_argument("--deb", type=Path, required=True)
    recording.add_argument("--out", type=Path, required=True)
    recording.add_argument("proof", nargs="+")
    return parser.parse_args(argv)


def main(argv: Sequence[str] | None = None) -> int:
    """Run one command; 1 with an `::error::` line when the release may not go out."""
    args = arguments(argv)
    try:
        if args.command == RECORD:
            record(args.version, args.run, args.deb, args.out, args.proof)
            return 0
        receipt = read_receipt(
            os.environ.get(RECEIPT_VARIABLE), os.environ["VERSION"], os.environ["GITHUB_SHA"]
        )
        if args.command == TAKE:
            take(receipt, os.environ["GITHUB_REPOSITORY"], args.artifacts)
        elif args.artifacts:
            require_digest(receipt, packages(args.artifacts, receipt.version))
    except (GateError, subprocess.CalledProcessError) as error:
        sys.stdout.write(f"::error::{error}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
