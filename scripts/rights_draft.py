"""Try the draft right with one disposable draft, or choose the way a release may go."""

import argparse
import fcntl
import hashlib
import http.client
import json
import os
import re
import secrets
import stat
import sys
import tempfile
import time
from contextlib import closing, contextmanager
from http import HTTPStatus
from pathlib import Path
from urllib.parse import parse_qs, quote, urlencode, urlsplit

import rights_image as image
import rights_night as night

HOST = "api.github.com"
PER_PAGE = 100
MAX_PAGES = 50
# One page of releases carries every file of each release.
MAX_BYTES = 32 * 1024 * 1024
TIMEOUT = 20
ABSENCE_READS = 3
CONFLICT, UNKNOWN = 1, 2
POST, DELETE = "POST", "DELETE"
TRY, PRELUDE, RECHECK = "try", "prelude", "recheck"
LATEST, COMMIT, ENDED = "latest", "commit", "completed"
RELATION, NEXT = 'rel="', 'rel="next"'
# The host's fixed sentence for a token without the permission. It is compared, never shown.
NO_PERMISSION = "Resource not accessible by integration"

NUMBER = "[1-9][0-9]{0,18}"
SHA = "[a-f0-9]{40}"
DIGEST = "sha256:[a-f0-9]{64}"
NONCE = "[a-f0-9]{64}"
TAG = "[A-Za-z0-9][A-Za-z0-9._+-]{0,199}"
LOGIN = r"[A-Za-z0-9][A-Za-z0-9-]{0,99}(\[bot\])?"
NAME = "[A-Za-z0-9_-][A-Za-z0-9._-]{0,99}"
REPO = f"{NAME}/{NAME}"

# A reservation is `reserved` before the create, `created` once its draft was seen, and
# `deleting` before the removal. Only the last one can prove both rights after an interruption.
RESERVED, CREATED, DELETING = "reserved", "created", "deleting"
RECORD = {
    "version": int,
    "repository": str,
    "ref": str,
    "run_id": int,
    "attempt": int,
    "creator": str,
    "target": str,
    "name": str,
    "nonce": str,
    "phase": str,
    "draft_id": (int, type(None)),
}
EVIDENCE = {
    "version",
    "repository",
    "candidate",
    "way",
    "latest",
    "release_id",
    "version_tag_present",
}
PROMOTE, DIRECT, RESUME = "promote-draft", "create-direct", "resume-published"


class Stop(Exception):  # noqa: N818 - a checked end of the command, not always an error
    """A fixed cause; nothing of the host or of an argument travels in it."""

    def __init__(self, code, cause):
        """Keep the exit class and the public word."""
        super().__init__(cause)
        self.code = code
        self.cause = cause


def require(condition, code, cause):
    """Stop unless the condition was positively shown."""
    if not condition:
        raise Stop(code, cause)


def matches(pattern, value):
    """Accept only a text that is the pattern from end to end."""
    return isinstance(value, str) and re.fullmatch(pattern, value) is not None


def number(value):
    """Accept a positive whole number, and no boolean in its place."""
    return type(value) is int and value > 0


class Api:
    """The one host, without redirects, proxies or addresses taken from an answer."""

    def __init__(self, repo):
        """Keep the credential in the header of this host's requests only."""
        token = os.environ.get("GITHUB_TOKEN", "")
        require(matches("[!-~]+", token), UNKNOWN, "credential")
        self.repo = repo
        self.headers = {
            "Authorization": "Bearer " + token,
            "User-Agent": "release-rights",
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
        }

    def call(self, method, route, body=None):
        """Return status, parsed answer and page links; no answer at all is a stop."""
        try:
            with closing(
                http.client.HTTPSConnection(HOST, timeout=TIMEOUT, context=image.tls_context())
            ) as conn:
                conn.set_debuglevel(0)
                raw = None if body is None else json.dumps(body).encode()
                conn.request(method, f"/repos/{self.repo}{route}", body=raw, headers=self.headers)
                with conn.getresponse() as response:
                    text = response.read(MAX_BYTES + 1)
                    require(len(text) <= MAX_BYTES, UNKNOWN, "unavailable")
                    answer = (
                        json.loads(text, object_pairs_hook=night.unique_fields) if text else None
                    )
                    return response.status, answer, response.getheader("Link", "")
        except (OSError, ValueError, RecursionError, http.client.HTTPException):
            raise Stop(UNKNOWN, "unavailable") from None

    def get(self, route, *, absent=False):
        """Read one object. Only where the caller allows it, a plain 404 answers None."""
        status, answer, _ = self.call("GET", route)
        if absent and status == HTTPStatus.NOT_FOUND:
            return None
        require(status == HTTPStatus.OK and isinstance(answer, dict), UNKNOWN, "unavailable")
        return answer

    def writable(self):
        """Ask whether the host names this repository and shows write permission on it."""
        answer = self.get("")
        require(answer.get("full_name") == self.repo, UNKNOWN, "unavailable")
        permissions = answer.get("permissions")
        return isinstance(permissions, dict) and permissions.get("push") is True

    def pages(self, route):
        """Read a complete list. A next link is checked, and the path is always our own."""
        rows = []
        for page in range(1, MAX_PAGES + 1):
            query = urlencode({"per_page": PER_PAGE, "page": page})
            status, answer, link = self.call("GET", f"{route}?{query}")
            require(
                status == HTTPStatus.OK
                and isinstance(answer, list)
                and all(isinstance(row, dict) for row in answer),
                UNKNOWN,
                "unavailable",
            )
            rows += answer
            if not self.has_next(link, route, page) and len(answer) < PER_PAGE:
                return rows
        raise Stop(UNKNOWN, "unavailable")

    def releases(self):
        """Read every release. A list that moved while it was read shows an id twice."""
        rows = self.pages("/releases")
        require(all(number(row.get("id")) for row in rows), UNKNOWN, "unavailable")
        require(len({row["id"] for row in rows}) == len(rows), UNKNOWN, "unavailable")
        return rows

    def has_next(self, link, route, page):
        """Tell whether a page follows. A link that leads elsewhere is a stop."""
        parts = [part.strip() for part in link.split(",") if NEXT in part]
        if not parts:
            require(not link or RELATION in link, UNKNOWN, "unavailable")
            return False
        found = night.NEXT_LINK.fullmatch(parts[0])
        require(len(parts) == 1 and found, UNKNOWN, "unavailable")
        url = urlsplit(found[1])
        # The host writes the repository either by name or by its number.
        known = url.path == f"/repos/{self.repo}{route}" or matches(
            f"/repositories/{NUMBER}{re.escape(route)}", url.path
        )
        query = {"per_page": [str(PER_PAGE)], "page": [str(page + 1)]}
        require(known and parse_qs(url.query) == query, UNKNOWN, "unavailable")
        return True

    def tag(self, name):
        """Return the commit a tag points to, or None. An annotated tag is not followed."""
        answer = self.get("/git/ref/tags/" + quote(name, safe=""), absent=True)
        if answer is None:
            return None
        target = answer.get("object")
        require(isinstance(target, dict), UNKNOWN, "unavailable")
        require(target.get("type") == COMMIT, UNKNOWN, "tag-object")
        require(matches(SHA, target.get("sha")), UNKNOWN, "unavailable")
        return target["sha"]


def read_private(path):
    """Read a regular file without following a link. An absent file answers None."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as stream:
        require(stat.S_ISREG(os.fstat(stream.fileno()).st_mode), UNKNOWN, "invalid-input")
        return stream.read()


def parse(raw, cause):
    """Parse one JSON object whose keys stand there once."""
    try:
        value = json.loads(raw, object_pairs_hook=night.unique_fields)
    except (ValueError, RecursionError, TypeError):
        raise Stop(UNKNOWN, cause) from None
    require(isinstance(value, dict), UNKNOWN, cause)
    return value


def sync_folder(path):
    """Make a rename or a removal in this folder durable."""
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def save(path, record):
    """Replace a record as a whole, and return only when it is on disk."""
    fd, name = tempfile.mkstemp(dir=path.parent)
    draft = Path(name)
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump(record, stream, sort_keys=True)
            stream.flush()
            os.fsync(stream.fileno())
        draft.replace(path)
    finally:
        draft.unlink(missing_ok=True)
    sync_folder(path.parent)


class Reservation:
    """The one recorded attempt of this repository and ref."""

    def __init__(self, folder, repo, ref):
        """Name the file by a digest, so no ref can lead out of the folder."""
        self.repo, self.ref = repo, ref
        scope = hashlib.sha256(f"{repo}\0{ref}".encode()).hexdigest()
        self.path = folder / f"{scope}.json"
        self.guard = folder / f"{scope}.lock"

    @contextmanager
    def held(self):
        """Let one process at a time work on this ref; a second one stops at once."""
        self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd = os.open(self.guard, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Stop(UNKNOWN, "busy") from None
            yield
        finally:
            os.close(fd)

    def load(self):
        """Return the recorded attempt, or None. A doubtful record stays and stops."""
        raw = read_private(self.path)
        if raw is None:
            return None
        record = parse(raw, "record")
        # bool passes isinstance(int), so the types are compared as they are.
        typed = record.keys() == RECORD.keys() and all(
            type(record[key]) in (kind if isinstance(kind, tuple) else (kind,))
            for key, kind in RECORD.items()
        )
        require(typed, UNKNOWN, "record")
        seen = record["phase"] in (CREATED, DELETING)
        require(
            record["version"] == 1
            and record["repository"] == self.repo
            and record["ref"] == self.ref
            and number(record["run_id"])
            and number(record["attempt"])
            and record["name"] == reserved_name(record["run_id"], record["attempt"])
            and matches(LOGIN, record["creator"])
            and matches(SHA, record["target"])
            and matches(NONCE, record["nonce"])
            and (number(record["draft_id"]) if seen else record["draft_id"] is None)
            and (seen or record["phase"] == RESERVED),
            UNKNOWN,
            "record",
        )
        return record

    def update(self, record, **fields):
        """Write the next step down before it is taken."""
        record.update(fields)
        save(self.path, record)

    def clear(self):
        """Forget the attempt, once its draft was shown to be gone."""
        self.path.unlink()
        sync_folder(self.path.parent)


def reserved_name(run, attempt):
    """Return a name that is no version and no candidate."""
    return f"rights-try-{run}-{attempt}"


def marker(record):
    """Return what the body of our own draft says."""
    return {key: record[key] for key in ("run_id", "attempt", "nonce")}


def carries(row, record):
    """Tell whether a body is exactly the marker of this attempt."""
    try:
        return parse(row.get("body"), "changed") == marker(record)
    except Stop:
        return False


def owned(row, record):
    """Tell whether every recorded field still fits and the draft is still private."""
    author = row.get("author")
    return (
        number(row.get("id"))
        and record["draft_id"] in (None, row["id"])
        and row.get("tag_name") == record["name"]
        and row.get("name") == record["name"]
        and row.get("target_commitish") == record["target"]
        and row.get("draft") is True
        and row.get("published_at") is None
        and row.get("assets") == []
        and isinstance(author, dict)
        and author.get("login") == record["creator"]
        and carries(row, record)
    )


def related(rows, record):
    """Return every release that has the reserved name or the recorded id."""
    return [
        row
        for row in rows
        if row.get("tag_name") == record["name"] or row["id"] == record["draft_id"]
    ]


class Trial:
    """One pass: clean an earlier attempt, or make one draft and remove exactly that."""

    def __init__(self, api, reservation):
        """Keep the host and the recorded attempt together."""
        self.api = api
        self.reservation = reservation

    def admit(self):
        """Give way to a real release that runs, waits or cannot be ruled out."""
        require(night.quiet(self.api.repo), UNKNOWN, night.DEFERRED)

    def create(self, record):
        """Reserve the attempt, then make its private draft."""
        self.admit()
        commit = self.api.get("/commits/" + record["target"], absent=True)
        require(commit and commit.get("sha") == record["target"], UNKNOWN, "target")
        require(not related(self.api.releases(), record), UNKNOWN, "ambiguous")
        require(self.api.tag(record["name"]) is None, UNKNOWN, "ambiguous")
        self.admit()
        self.reservation.update(record)
        status, answer, _ = self.api.call(
            POST,
            "/releases",
            {
                "tag_name": record["name"],
                "target_commitish": record["target"],
                "name": record["name"],
                "body": json.dumps(marker(record)),
                "draft": True,
                "prerelease": True,
            },
        )
        answer = answer if isinstance(answer, dict) else {}
        if status == HTTPStatus.FORBIDDEN and answer.get("message") == NO_PERMISSION:
            require(not related(self.api.releases(), record), UNKNOWN, "ambiguous")
            self.reservation.clear()
            raise Stop(CONFLICT, night.DENIED)
        require(status == HTTPStatus.CREATED, UNKNOWN, "unfinished")
        require(owned(answer, record), UNKNOWN, "changed")
        self.reservation.update(record, phase=CREATED, draft_id=answer["id"])
        self.remove(record)

    def recover(self, record):
        """Clean what an ended run left. This pass never makes a draft of its own."""
        run = self.api.get(f"/actions/runs/{record['run_id']}", absent=True)
        require(
            run and run.get("id") == record["run_id"] and run.get("status") == ENDED,
            UNKNOWN,
            "run-not-ended",
        )
        rows = self.api.releases()
        found = related(rows, record)
        require(len(found) <= 1, UNKNOWN, "ambiguous")
        if found:
            require(owned(found[0], record), UNKNOWN, "changed")
            if record["draft_id"] is None:
                self.reservation.update(record, phase=CREATED, draft_id=found[0]["id"])
            self.remove(record)
            return
        # A renamed draft still carries the nonce.
        require(
            record["draft_id"] or not any(carries(row, record) for row in rows),
            UNKNOWN,
            "changed",
        )
        # Without write permission the host hides drafts, so an empty list proves nothing.
        require(self.api.writable(), UNKNOWN, "unavailable")
        require(self.gone(record), UNKNOWN, "unfinished")
        proven = record["phase"] == DELETING
        self.reservation.clear()
        # No removal of ours was recorded: nothing is left, and nothing was shown either.
        require(proven, UNKNOWN, "not-tried")

    def remove(self, record):
        """Remove the recorded draft after a last reading, then confirm that it is gone."""
        found = related(self.api.releases(), record)
        require(all(row["id"] == record["draft_id"] for row in found), UNKNOWN, "ambiguous")
        require(self.api.tag(record["name"]) is None, UNKNOWN, "changed")
        self.admit()
        route = f"/releases/{record['draft_id']}"
        last = self.api.get(route, absent=True)
        require(last and owned(last, record), UNKNOWN, "changed")
        self.reservation.update(record, phase=DELETING)
        status, _, _ = self.api.call(DELETE, route)
        if status != HTTPStatus.NO_CONTENT:
            # A refusal is no removal of ours, whoever removes the draft later.
            self.reservation.update(record, phase=CREATED)
            raise Stop(UNKNOWN, "unfinished")
        for left in reversed(range(ABSENCE_READS)):
            if self.gone(record):
                self.reservation.clear()
                return
            if left:
                time.sleep(1)
        raise Stop(UNKNOWN, "unfinished")

    def gone(self, record):
        """Ask for the id and for the whole list; both must be without the draft."""
        if record["draft_id"]:
            route = f"/releases/{record['draft_id']}"
            if self.api.get(route, absent=True) is not None:
                return False
        return not related(self.api.releases(), record)


def attempt(args):
    """Clean an earlier attempt of this ref, or try the right once."""
    ref = os.environ.get("GITHUB_REF", "")
    require(
        matches("refs/heads/[!-~]{1,400}", ref)
        and matches(NUMBER, args.run_id)
        and matches(NUMBER, args.attempt)
        and matches(LOGIN, args.creator)
        and matches(SHA, args.target),
        UNKNOWN,
        "invalid-input",
    )
    reservation = Reservation(args.state_dir, args.repo, ref)
    trial = Trial(Api(args.repo), reservation)
    with reservation.held():
        earlier = reservation.load()
        if earlier:
            trial.recover(earlier)
        else:
            run, count = int(args.run_id), int(args.attempt)
            trial.create(
                {
                    "version": 1,
                    "repository": args.repo,
                    "ref": ref,
                    "run_id": run,
                    "attempt": count,
                    "creator": args.creator,
                    "target": args.target,
                    "name": reserved_name(run, count),
                    "nonce": secrets.token_hex(32),
                    "phase": RESERVED,
                    "draft_id": None,
                }
            )
    return {"outcome": night.GREEN, "cause": "verified"}


def load_candidate(path):
    """Read the candidate once, so its digest and its fields are of the same bytes."""
    raw = read_private(path)
    require(raw is not None, UNKNOWN, "invalid-input")
    item = parse(raw, "invalid-input")
    needed = {"candidate_tag", "version_tag", "target", "assets"}
    direct = item.get("direct", False)
    assets = item.get("assets")
    require(
        needed <= item.keys() <= needed | {"direct", "latest"}
        and type(direct) is bool
        and (type(item.get("latest")) is bool if direct else LATEST not in item)
        and matches(TAG, item["candidate_tag"])
        and matches(TAG, item["version_tag"])
        and item["candidate_tag"] != item["version_tag"]
        and matches(SHA, item["target"])
        and isinstance(assets, dict)
        and assets
        and all(name and matches(DIGEST, digest) for name, digest in assets.items()),
        UNKNOWN,
        "invalid-input",
    )
    return item, "sha256:" + hashlib.sha256(raw).hexdigest()


def check_files(api, release, expected):
    """Compare every page of a release's files with the candidate, both ways."""
    rows = api.pages(f"/releases/{release['id']}/assets")
    files = {}
    for row in rows:
        name, digest = row.get("name"), row.get("digest")
        require(
            isinstance(name, str) and name not in files and matches(DIGEST, digest),
            UNKNOWN,
            "unavailable",
        )
        files[name] = digest
    require(files == expected, CONFLICT, "digest-mismatch")


def choose(api, item):
    """Return the one way that the host's present state allows, and what was seen."""
    names = (item["candidate_tag"], item["version_tag"])
    found = [row for row in api.releases() if row.get("tag_name") in names]
    require(len(found) <= 1, CONFLICT, "ambiguous")
    tagged = api.tag(item["version_tag"])
    require(tagged in (None, item["target"]), CONFLICT, "tag-conflict")
    writable = api.writable()
    direct = item.get("direct", False)
    if not found:
        require(direct, CONFLICT, "no-way")
        require(writable, CONFLICT, night.DENIED)
        return DIRECT, None, tagged
    # The list can be older than the release itself.
    release = api.get(f"/releases/{found[0]['id']}")
    same = ("id", "tag_name", "draft", "target_commitish")
    require(all(release.get(key) == found[0].get(key) for key in same), CONFLICT, "changed")
    require(type(release["draft"]) is bool, UNKNOWN, "unavailable")
    private = release["draft"]
    require(release["tag_name"] == names[0 if private else 1], CONFLICT, "ambiguous")
    require(release["target_commitish"] == item["target"], CONFLICT, "target-mismatch")
    if private:
        require(not direct, CONFLICT, "ambiguous")
    else:
        require(tagged, CONFLICT, "tag-conflict")
        # Without write permission a draft beside the public release stays unseen.
        require(writable, UNKNOWN, "drafts-unseen")
    check_files(api, release, item["assets"])
    return (PROMOTE if private else RESUME), release["id"], tagged


def load_evidence(path):
    """Read evidence of an earlier prelude; any other file there is left alone."""
    raw = read_private(path)
    if raw is None:
        return None
    record = parse(raw, "evidence")
    require(record.keys() == EVIDENCE and record["version"] == 1, UNKNOWN, "evidence")
    return record


def publication(args):
    """Choose the way, or confirm it directly before the caller's write."""
    earlier = load_evidence(args.evidence)
    again = args.command == RECHECK
    require(earlier or not again, UNKNOWN, "evidence")
    if earlier and not again:
        args.evidence.unlink()
    item, digest = load_candidate(args.candidate)
    way, release_id, tagged = choose(Api(args.repo), item)
    record = {
        "version": 1,
        "repository": args.repo,
        "candidate": digest,
        "way": way,
        "latest": item["latest"] if way == DIRECT else None,
        "release_id": release_id,
        "version_tag_present": tagged is not None,
    }
    if again:
        require(record == earlier, CONFLICT, "way-changed")
    else:
        save(args.evidence, record)
    answer = {"outcome": night.GREEN, "way": way}
    return answer | ({"latest": record["latest"]} if way == DIRECT else {})


class Once(argparse.Action):
    """Refuse an option that is given twice, instead of taking the last one."""

    def __call__(self, parser, namespace, values, option_string=None):
        """Store the first value only."""
        if getattr(namespace, self.dest) is not None:
            parser.error("repeated")
        setattr(namespace, self.dest, values)


class Parser(argparse.ArgumentParser):
    """An argument parser that repeats nothing of what it was given."""

    def error(self, message):
        """Discard the diagnostic, which can include a private argument."""
        raise Stop(UNKNOWN, "invalid-input")


def arguments():
    """Read the command line."""
    parser = Parser(description=__doc__, allow_abbrev=False)
    commands = parser.add_subparsers(dest="command", required=True)
    options = {
        TRY: ("state-dir", "run-id", "attempt", "creator", "target"),
        PRELUDE: ("candidate", "evidence"),
        RECHECK: ("candidate", "evidence"),
    }
    helps = {
        TRY: "make one private draft and remove it, or clean an ended attempt",
        PRELUDE: "choose the way of the publication and record it; writes nothing at the host",
        RECHECK: "confirm the recorded way directly before the publication; writes nothing",
    }
    for command, names in options.items():
        sub = commands.add_parser(command, help=helps[command], allow_abbrev=False)
        for name in ("repo", *names):
            kind = Path if name in ("state-dir", "candidate", "evidence") else str
            sub.add_argument(f"--{name}", required=True, action=Once, type=kind)
    args = parser.parse_args()
    require(
        matches(REPO, args.repo) and not {".", ".."} & set(args.repo.split("/")),
        UNKNOWN,
        "invalid-input",
    )
    return args


def main():
    """Print one fixed answer: 0 is verified, 1 a conflict or denial, 2 not known."""
    try:
        args = arguments()
        answer, code = (attempt if args.command == TRY else publication)(args), 0
    except Stop as stop:
        code = stop.code
        outcome = "red" if code == CONFLICT else "missing"
        answer = {"outcome": outcome, "cause": stop.cause}
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        answer, code = {"outcome": "missing", "cause": "unavailable"}, UNKNOWN
    sys.stdout.write(json.dumps(answer, sort_keys=True) + "\n")
    return code


if __name__ == "__main__":
    sys.exit(main())
