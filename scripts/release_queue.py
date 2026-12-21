"""Check release queue issue references and audit the raw identities in a proof range."""

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

SHA: Final = re.compile(r"[0-9a-f]{40}")
TRACKER_REFERENCE: Final = re.compile(
    r"(?<![\w/])(?:dreamference/ragon-tracker#[1-9][0-9]*"
    r"|https://github\.com/dreamference/ragon-tracker/issues/[1-9][0-9]*)(?![\w/#-])",
    re.IGNORECASE,
)
HTML_COMMENT: Final = re.compile(r"<!--.*?(?:-->|\Z)", re.DOTALL)
GITHUB_IDENTITY: Final = "GitHub <noreply@github.com>"
OPEN: Final = "open"
MERGE_PARENT_COUNT: Final = 2
PULL_REQUEST: Final = "pull_request"
MERGE_GROUP: Final = "merge_group"
CHECK: Final = "check"


class QueueCheckError(ValueError):
    """An issue-reference or audit failure safe to print in a log."""


def has_tracker_reference(title: str, body: str | None) -> bool:
    """Find a canonical tracker reference outside HTML comments."""
    text = HTML_COMMENT.sub("\n", f"{title}\n{body or ''}")
    return TRACKER_REFERENCE.search(text) is not None


def github_get(path: str) -> dict[str, Any]:
    """Read one GitHub object without exposing credentials or body text on failure."""
    result = subprocess.run(
        ["gh", "api", f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"],
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    return json.loads(result.stdout)


def group_pull_request(group: dict[str, Any]) -> dict[str, Any]:
    """Resolve the queued PR and verify that it matches the tested merge commit."""
    base = group["base_ref"].removeprefix("refs/heads/")
    queue_ref = group["head_ref"].removeprefix("refs/heads/")
    match = re.fullmatch(
        rf"gh-readonly-queue/{re.escape(base)}/pr-([1-9][0-9]*)-[0-9a-f]{{40}}", queue_ref
    )
    head = group["head_sha"]
    if match is None or not SHA.fullmatch(head):
        raise QueueCheckError("Unrecognized merge group ref or commit.")
    pull = github_get(f"pulls/{match[1]}")
    merge = github_get(f"git/commits/{head}")
    parents = merge["parents"]
    if (
        pull["state"] != OPEN
        or pull["base"]["ref"] != base
        or len(parents) != MERGE_PARENT_COUNT
        or parents[1]["sha"] != pull["head"]["sha"]
    ):
        raise QueueCheckError("The live pull request does not match the queued merge commit.")
    return pull


def check_event(event_name: str, event: dict[str, Any]) -> None:
    """Require a tracker reference on the pull request or its current queue entry."""
    if event_name == PULL_REQUEST:
        pull = event["pull_request"]
    elif event_name == MERGE_GROUP:
        pull = group_pull_request(event["merge_group"])
    else:
        raise QueueCheckError("Unsupported GitHub Actions event.")
    if not has_tracker_reference(pull["title"], pull["body"]):
        raise QueueCheckError(
            "Name an issue as dreamference/ragon-tracker#123 or use its full GitHub URL."
        )


def git(*args: str) -> str:
    """Read Git data from a local proof checkout."""
    return subprocess.run(
        ["git", "--no-replace-objects", "-c", "trailer.separators=:", *args],
        capture_output=True,
        text=True,
        check=True,
    ).stdout


def audit_range(base: str, head: str, allowed_identities: list[str]) -> int:
    """Check all commits introduced since base and return the audited commit count."""
    if not SHA.fullmatch(base) or not SHA.fullmatch(head):
        raise QueueCheckError("Supply the full base and head commit SHAs.")
    git("merge-base", "--is-ancestor", base, head)
    introduced = git("rev-list", f"{base}..{head}").splitlines()
    if not introduced:
        raise QueueCheckError("The queue proof range is empty.")

    allowed = {GITHUB_IDENTITY, *allowed_identities}
    for sha in introduced:
        author, committer, trailers = git(
            "show", "-s", "--format=%an <%ae>%x00%cn <%ce>%x00%(trailers:only,unfold)", sha
        ).split("\0")
        if author not in allowed:
            raise QueueCheckError(
                f"{sha}: unapproved author identity. Stop and return to the owner."
            )
        if committer not in allowed:
            raise QueueCheckError(
                f"{sha}: unapproved committer identity. Stop and return to the owner."
            )
        for trailer in trailers.splitlines():
            if trailer and not re.fullmatch(r"Ragon-Tokens: [0-9]+|Made-with: ragon", trailer):
                raise QueueCheckError(f"{sha}: unapproved trailer. Stop and return to the owner.")
    return len(introduced)


def main() -> int:
    """Run the workflow check or audit a fetched proof range."""
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser(CHECK, help="check the GitHub Actions event")
    audit = commands.add_parser("audit", help="audit all commits from BASE to HEAD")
    audit.add_argument("base")
    audit.add_argument("head")
    audit.add_argument("--allow-identity", action="append", default=[], metavar="NAME <EMAIL>")
    args = parser.parse_args()
    try:
        if args.command == CHECK:
            event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
            check_event(os.environ["GITHUB_EVENT_NAME"], event)
            print("Release queue issue reference passed.")  # noqa: T201 - CLI output
        else:
            count = audit_range(args.base, args.head, args.allow_identity)
            print(f"Audited {count} commits.")  # noqa: T201 - CLI output
    except QueueCheckError as error:
        print(error, file=sys.stderr)  # noqa: T201 - CLI diagnostic
        return 1
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError):
        print("Could not verify the release queue input.", file=sys.stderr)  # noqa: T201
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
