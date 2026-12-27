"""Compare a release commit's workflow files with the default branch's, before anything is built.

GitHub lets the release workflow's token create a release on a commit only when that commit's
``.github/workflows`` adds or changes nothing against the default branch; otherwise the last job of
the run is refused with "HTTP 403: Resource not accessible by integration", after hours of builds
(bug #1661). ``release.yml`` runs this in its first job.

Usage: release_workflow_files.py --default-branch main [--mode shadow]

The mode is the repository variable ``RELEASE_WORKFLOW_CHECK``. ``live`` stops the run on a
difference, ``off`` checks nothing, and ``shadow`` (the default, also for an empty or unknown value)
prints a warning with what ``live`` would have done. Run it in a checkout that has
``origin/<default branch>``. Standard library only.
"""

import argparse
import subprocess
import sys

WORKFLOWS = ".github/workflows"
OFF, SHADOW, LIVE = "off", "shadow", "live"
_LISTED = 20


def _say(line: str) -> None:
    sys.stdout.write(f"{line}\n")


def _git(*args: str) -> str:
    return subprocess.run(["git", *args], check=True, capture_output=True, text=True).stdout


def differing_files(base: str, commit: str = "HEAD") -> list[str]:
    """The workflow files that differ between two commits, sorted by name.

    Args:
        base: the default branch's commit or ref.
        commit: the commit to be released.

    Raises:
        subprocess.CalledProcessError: when git does not know one of the two.
    """
    return _git("diff", "--name-only", "--no-renames", base, commit, "--", WORKFLOWS).splitlines()


def main(argv: list[str] | None = None) -> int:
    """Run the check; exit 1 in ``live`` when the files differ or cannot be compared."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--default-branch", required=True)
    parser.add_argument("--mode", default=SHADOW)
    args = parser.parse_args(argv)
    mode = args.mode if args.mode in (OFF, SHADOW, LIVE) else SHADOW
    if mode == OFF:
        _say("RELEASE_WORKFLOW_CHECK is off: the workflow files were not compared.")
        return 0
    base = f"origin/{args.default_branch}"
    try:
        differing = differing_files(base)
    except subprocess.CalledProcessError as error:
        detail = " ".join((error.stderr or "").split())
        problem = f"The workflow files could not be compared with {base}: {detail}."
    else:
        if not differing:
            _say(f"The workflow files equal {base}'s.")
            return 0
        listing = ", ".join(name.removeprefix(f"{WORKFLOWS}/") for name in differing[:_LISTED])
        if len(differing) > _LISTED:
            listing += f" and {len(differing) - _LISTED} more"
        problem = (
            f"{len(differing)} workflow files differ from {base}: {listing}. GitHub refuses to create "
            f"a release on such a commit (HTTP 403); make {WORKFLOWS} equal on both branches first."
        )
    if mode == LIVE:
        _say(f"::error::{problem}")
        return 1
    _say(f"::warning::{problem} Shadow: the run goes on; live would have stopped it here.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
