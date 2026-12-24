"""Check queue references, proof identities and known-bug register removals."""

import argparse
import json
import os
import re
import subprocess
import sys
from collections import Counter
from pathlib import Path
from typing import Any, Final

SHA: Final = re.compile(r"[0-9a-f]{40}")
TRACKER_REFERENCE: Final = re.compile(
    r"(?<![\w/.-])(?:dreamference/ragon-tracker#[1-9][0-9]*"
    r"|https://github\.com/dreamference/ragon-tracker/issues/[1-9][0-9]*)(?![\w/#-])",
    re.IGNORECASE,
)
MARKDOWN: Final = re.compile(
    r"^ {0,3}(?P<fence>`{3,})[^`\n]*\n.*?"
    r"(?:^ {0,3}(?P=fence)`*[ \t]*$|\Z)"
    r"|(?<!`)(?P<span>`+)(?!`).+?(?<!`)(?P=span)(?!`)"
    r"|(?P<comment><!--.*?-->)",
    re.DOTALL | re.MULTILINE,
)
GITHUB_IDENTITY: Final = "GitHub <noreply@github.com>"
BOT_IDENTITY: Final = re.compile(
    r"(?P<login>[a-z0-9]+(?:-[a-z0-9]+)*\[bot\]) "
    r"<[1-9][0-9]*\+(?P=login)@users\.noreply\.github\.com>"
)
GITHUB_MERGE_SUBJECT: Final = re.compile(r"Merge pull request #[1-9][0-9]* from [^\s/]+/\S+")
CONVENTIONAL_TITLE: Final = re.compile(
    r"(?:build|chore|ci|docs|feat|fix|perf|refactor|revert|style|test)(?:\([^)]+\))?!?:\s+\S.*"
)
PERSONAL_TRAILER: Final = re.compile(
    r"\s*(?:signed-off|reviewed|acked|tested|reported|helped)-by\s*:", re.IGNORECASE
)
TRAILER: Final = re.compile(r"\s*[\w.-]+\s*:")
RAGON_TRAILER: Final = re.compile(r"Ragon-Tokens: [0-9]+|Made-with: ragon")
RAGON_TRAILER_KEY: Final = re.compile(r"\s*(?:Ragon-Tokens|Made-with)\s*:", re.IGNORECASE)
OPEN: Final = "open"
MERGE_PARENT_COUNT: Final = 2
MERGE_TITLE_LINE: Final = 2
PULL_REQUEST: Final = "pull_request"
MERGE_GROUP: Final = "merge_group"
CHECK: Final = "check"
CHECK_KNOWN_BUGS: Final = "check-known-bugs"
KNOWN_BUGS: Final = "tests/known_bugs.txt"
HUNK: Final = re.compile(
    rb"^@@ -(?P<start>[0-9]+)(?:,(?P<size>[0-9]+))? \+[0-9,]+ @@(?P<function>.*)$", re.MULTILINE
)


class QueueCheckError(ValueError):
    """An issue-reference or audit failure safe to print in a log."""


def has_tracker_reference(title: str, body: str | None) -> bool:
    """Find a canonical tracker reference outside HTML comments."""
    return any(
        TRACKER_REFERENCE.search(
            MARKDOWN.sub(lambda match: "\n" if match["comment"] else match[0], field)
        )
        for field in (title, body or "")
    )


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
        ["git", "--no-replace-objects", *args],
        capture_output=True,
        text=True,
        check=True,
    ).stdout


def known_bug_entries(revision: str) -> set[str]:
    """Read the register from a commit or tree, with an absent file treated as empty."""
    tree = git("rev-parse", "--verify", "--end-of-options", f"{revision}^{{tree}}").strip()
    if not git("ls-tree", tree, "--", KNOWN_BUGS):
        return set()
    return {
        line
        for line in git("show", f"{tree}:{KNOWN_BUGS}").splitlines()
        if line.strip() and not line.startswith("#")
    }


def fix_places(patch: bytes) -> list[str]:
    """Name where each hunk of a patch is, which its patch id leaves out.

    A place is the file, the function text of the hunk header and, when the file held the hunk's
    old lines more than once, which of them it changed. Line numbers are no place: a copy moves.
    """
    places = []
    for part in re.split(rb"^diff --git ", patch, flags=re.MULTILINE)[1:]:
        name = part.partition(b"\n")[0]
        blob = re.search(rb"^index ([0-9a-f]+)\.\.\S+(?P<submodule> 160000)?", part, re.MULTILINE)
        hunks = list(HUNK.finditer(part))
        if blob is None or not hunks:
            continue
        lines: list[bytes] = []
        if blob[1].strip(b"0") and not blob["submodule"]:
            show = ["git", "--no-replace-objects", "cat-file", "blob", blob[1].decode()]
            lines = subprocess.run(show, capture_output=True, check=True).stdout.split(b"\n")
        for hunk in hunks:
            start, size = int(hunk["start"]) - 1, int(hunk["size"] or 1)
            old = lines[start : start + size] if size else []
            same = [at for at in range(len(lines)) if old and lines[at : at + size] == old]
            which = f"{same.index(start) + 1} of {len(same)}" if same else ""
            places.append(f"{name!r} {hunk['function']!r} {which}")
    return places


def fix_name(commit: str) -> str:
    """Name a fix so that only its copies share the name: author, date, title, patch id and places.

    The patch id is of the whole commit, whitespace included. The register is read without the
    rows around the change, which differ where another row was added. A commit without a patch id
    is named by itself, so it is a copy of nothing.
    """
    diff = ("diff-tree", "--no-commit-id", "-p", "--binary", "--full-index")
    plain = ("--no-ext-diff", "--no-textconv")
    parts = (
        ("-U3", commit, "--", ".", f":(exclude){KNOWN_BUGS}"),
        ("-U0", commit, "--", KNOWN_BUGS),
    )
    code, register = (
        subprocess.run(
            ["git", "--no-replace-objects", *diff, *plain, *part], capture_output=True, check=True
        ).stdout
        for part in parts
    )
    # Not `--stable` alone: it takes two changes that differ in indentation only for one.
    found = subprocess.run(
        ["git", "patch-id", "--verbatim"], input=code + register, capture_output=True, check=True
    ).stdout.split()
    title = git("show", "-s", "--format=%ae %at %s", commit).strip()
    return " ".join([title, found[0].decode() if found else commit, *fix_places(code)])


def known_bug_history(base: str, side: str, entry: str) -> tuple[bool | None, Counter[str]]:
    """What one side did to the entry: its newest edit (True: added) and how often each fix is in it.

    Merge commits are left out: a union there revives an entry that nobody asked for. A fix is
    named by its author, date, title, change and place, which a cherry-pick keeps. It counts again
    only when it follows an added entry on the same path of commits: copies on parallel paths, or
    twice in a row, are one fix that came in on two ways.
    """
    newest: bool | None = None
    paths: dict[str, tuple[bool, Counter[str]]] = {}
    fixes: Counter[str] = Counter()
    order = ("--topo-order", "--reverse", "--full-history", "--no-merges")
    for commit in git("rev-list", *order, f"{base}..{side}", "--", KNOWN_BUGS).split():
        parent = git("rev-parse", f"{commit}^@").strip()
        before = bool(parent) and entry in known_bug_entries(parent)
        after = entry in known_bug_entries(commit)
        if before == after:
            continue
        newest = after
        # The most often each fix is on one path to this commit, and on one that ends in an add.
        known: Counter[str] = Counter()
        marked: Counter[str] = Counter()
        for older in paths.keys() & set(git("rev-list", f"{base}..{commit}").split()):
            added, counts = paths[older]
            known |= counts
            if added:
                marked |= counts
        if not newest:
            known |= marked + Counter([fix_name(commit)])
        paths[commit] = (newest, known)
        fixes |= known
    return newest, fixes


def renewed(base: str, side: str, other: str, entry: str) -> bool:
    """Did this side add the entry again on purpose, after every fix that the other side has?

    A fix that this side does not know, or an entry that the other side lost in a merge commit,
    leaves the question open: then the removal stands. A branch rebased on the other side by hand
    has a new base without the entry, and may add it.
    """
    ours, known = known_bug_history(base, side, entry)
    theirs, fixes = known_bug_history(base, other, entry)
    return ours is True and theirs is False and fixes <= known


def check_known_bug_removals(base: str, target: str, incoming: str, result: str) -> None:
    """Refuse a replay or merge that restores a register entry removed on either side.

    An entry that one side removed and then added again is a new mark, and stays.
    """
    ours, theirs = known_bug_entries(target), known_bug_entries(incoming)
    for entry in (known_bug_entries(base) - (ours & theirs)) & known_bug_entries(result):
        sides = (target, incoming) if entry in ours else (incoming, target)
        if entry not in ours | theirs or not renewed(base, *sides, entry):
            raise QueueCheckError(
                f"{KNOWN_BUGS}: replay or merge restored a removed known-bug entry."
            )


def check_commit_message(
    message: str, github_merge: bool, stripped_lines: tuple[re.Pattern[str], ...]
) -> None:
    """Reject attribution anywhere and validate the final trailer paragraph."""
    lines = message.splitlines()
    while lines and not lines[-1].strip():
        lines.pop()
    final_paragraph = max((i + 1 for i, line in enumerate(lines) if not line.strip()), default=1)
    for i, line in enumerate(lines):
        if PERSONAL_TRAILER.match(line) or any(rule.search(line) for rule in stripped_lines):
            raise QueueCheckError("unapproved trailer or attribution")
        if (
            i == MERGE_TITLE_LINE
            and github_merge
            and GITHUB_MERGE_SUBJECT.fullmatch(lines[0])
            and not lines[1].strip()
            and CONVENTIONAL_TITLE.fullmatch(line)
        ):
            continue
        if not (RAGON_TRAILER_KEY.match(line) or (i >= final_paragraph and TRAILER.match(line))):
            continue
        if i < final_paragraph or not RAGON_TRAILER.fullmatch(line):
            raise QueueCheckError("unapproved trailer")
        # A trailer continuation or mixed paragraph would change the approved value.
        if not all(RAGON_TRAILER.fullmatch(value) for value in lines[final_paragraph:]):
            raise QueueCheckError("unapproved trailer block")
        break


def commits_in_range(base: str, head: str) -> list[str]:
    """List commits introduced by a forward, non-empty proof range."""
    if not SHA.fullmatch(base) or not SHA.fullmatch(head):
        raise QueueCheckError("Supply the full base and head commit SHAs.")
    git("merge-base", "--is-ancestor", base, head)
    introduced = git("rev-list", f"{base}..{head}").splitlines()
    if not introduced:
        raise QueueCheckError("The queue proof range is empty.")
    return introduced


def audit_range(base: str, head: str, allowed_identities: list[str]) -> int:
    """Check all commits introduced since base and return the audited commit count."""
    # The GitHub Actions check uses only the standard library.
    if __package__:
        from .as_team import STRIPPED_LINES, MessageGuard, Refusal
    else:
        from as_team import STRIPPED_LINES, MessageGuard, Refusal

    if any(
        value != GITHUB_IDENTITY and not BOT_IDENTITY.fullmatch(value)
        for value in allowed_identities
    ):
        raise QueueCheckError(
            "Unapproved --allow-identity value. Supply a GitHub App bot identity."
        )
    introduced = commits_in_range(base, head)
    allowed = {GITHUB_IDENTITY, *allowed_identities}
    guard = MessageGuard()
    guard.lists = [path for path in guard.lists if path.exists()]
    for sha in introduced:
        author, committer, parents, message = git(
            "show", "-s", "--format=%an <%ae>%x00%cn <%ce>%x00%P%x00%B", sha
        ).split("\0", maxsplit=3)
        if author not in allowed:
            raise QueueCheckError(
                f"{sha}: unapproved author identity. Stop and return to the owner."
            )
        if committer not in allowed:
            raise QueueCheckError(
                f"{sha}: unapproved committer identity. Stop and return to the owner."
            )
        try:
            for value in (author, committer, message):
                guard.refuse_named(value)
            check_commit_message(
                message,
                committer == GITHUB_IDENTITY and len(parents.split()) == MERGE_PARENT_COUNT,
                STRIPPED_LINES,
            )
        except Refusal:
            raise QueueCheckError(
                f"{sha}: anonymity denylist check failed. Stop and return to the owner."
            ) from None
        except QueueCheckError as error:
            raise QueueCheckError(f"{sha}: {error}. Stop and return to the owner.") from None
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
    known_bugs = commands.add_parser(
        CHECK_KNOWN_BUGS, help="refuse restored entries in a replay or merge result"
    )
    for revision in ("base", "target", "incoming", "result"):
        known_bugs.add_argument(revision)
    args = parser.parse_args()
    try:
        if args.command == CHECK:
            event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())
            check_event(os.environ["GITHUB_EVENT_NAME"], event)
            print("Release queue issue reference passed.")  # noqa: T201 - CLI output
        elif args.command == CHECK_KNOWN_BUGS:
            check_known_bug_removals(args.base, args.target, args.incoming, args.result)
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
