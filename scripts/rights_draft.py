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
TRY, SETTLE, PRELUDE, RECHECK = "try", "settle", "prelude", "recheck"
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

# The caller sets this to "none" only where it was shown that the host makes and removes a draft
# without an event, a message or a further publishing step. Anything else means: not tried.
SIDE_EFFECTS, NONE = "RIGHTS_DRAFT_SIDE_EFFECTS", "none"
RUNNER = "GITHUB_ACTIONS"
JOB = {"GITHUB_RUN_ID": NUMBER, "GITHUB_RUN_ATTEMPT": NUMBER, "GITHUB_SHA": SHA}

# Each step is written down before it is taken. `reserved` was never sent. `sending` may be on its
# way and stays open until its draft was found and removed, or a person settles it. `created` has
# a draft that was seen. The removal of a `deleting` one may have been sent. From `sending` on, no
# answer leads back: the same try only reads, and another one takes away what still stands there.
RESERVED, SENDING, CREATED = "reserved", "sending", "created"
DELETING = "deleting"
# A finished try keeps its word, and only `verified` is a proof: its own create and its own
# removal, both confirmed.
VERIFIED, DENIED = "verified", night.DENIED
RECOVERED, ABSENT, SETTLED = "recovered", "absent", "settled"
# The try of a pass that was spent on the draft of an older one.
CLEANUP = "cleanup"
# The answer, not a phase: the draft of this try stands there and this try may not remove it.
OPEN = "open"
FINISHED = {VERIFIED, DENIED, RECOVERED, ABSENT, SETTLED, CLEANUP}
WITHOUT_DRAFT = {RESERVED, SENDING, DENIED}
WITH_DRAFT = {CREATED, DELETING, VERIFIED}
RECORD = {
    "version": (int,),
    "repository": (str,),
    "ref": (str,),
    "run_id": (int,),
    "attempt": (int,),
    "creator": (str,),
    "target": (str,),
    "name": (str,),
    "nonce": (str,),
    "phase": (str,),
    "draft_id": (int, type(None)),
}
EVIDENCE = {
    "version": (int,),
    "repository": (str,),
    "candidate": (str,),
    "run_id": (int, type(None)),
    "attempt": (int, type(None)),
    "head": (str, type(None)),
    "way": (str,),
    "latest": (bool, type(None)),
    "release_id": (int, type(None)),
    "version_tag_present": (bool,),
}
# Version 1 had one state for "never sent" and "may be on its way", and a receipt without a job.
VERSION = 2
LEFTOVER = {"ambiguous", "changed", OPEN, "record", "run-not-ended", "unfinished", "unsettled"}
LOOK = (
    "Open the record of this ref in the state folder. At the host, look for the draft with its "
    "draft_id, or without one for the title and tag rights-try-RUN-ATTEMPT. It is the leftover "
    "only if it is still private, has no file, and its text is exactly the run_id, attempt and "
    "nonce of the record. Remove only that one, then run settle for this run and attempt. Leave "
    "alone whatever is published, renamed, changed, has a file or stands there twice."
)
WAIT = (
    "This try sends nothing more. A later try of this ref, after this run has ended, or a person "
    "takes the draft away. "
)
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


def typed(record, schema):
    """Compare keys and exact types; isinstance would take a boolean for a number."""
    return record.keys() == schema.keys() and all(
        type(record[key]) in kinds for key, kinds in schema.items()
    )


def same(one, other):
    """Compare two answers with their types: 1, 1.0 and true are three things."""
    return json.dumps(one, sort_keys=True) == json.dumps(other, sort_keys=True)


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
        # A row without a readable tag or state could be the one that stands in the way.
        readable = all(
            number(row.get("id"))
            and isinstance(row.get("tag_name"), str)
            and row["tag_name"]
            and type(row.get("draft")) is bool
            for row in rows
        )
        require(readable, UNKNOWN, "unavailable")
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

    def has_commit(self, sha):
        """Ask the host whether it knows exactly this commit."""
        answer = self.get("/commits/" + sha, absent=True)
        return answer is not None and answer.get("sha") == sha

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


def save(path, record, *, fresh=False):
    """Write a record as a whole and return only when it is on disk. Fresh replaces nothing."""
    fd, name = tempfile.mkstemp(dir=path.parent)
    draft = Path(name)
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump(record, stream, sort_keys=True)
            stream.flush()
            os.fsync(stream.fileno())
        if fresh:
            path.hardlink_to(draft)
        else:
            draft.replace(path)
    finally:
        draft.unlink(missing_ok=True)
    sync_folder(path.parent)


@contextmanager
def locked(path, flags):
    """Let one process at a time work here; a second one stops at once."""
    fd = os.open(path, flags | os.O_NOFOLLOW, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise Stop(UNKNOWN, "busy") from None
        yield
    finally:
        os.close(fd)


class Reservation:
    """The recorded tries of this repository and ref: one file each, at most one of them open."""

    def __init__(self, folder, repo, ref):
        """Name the files by a digest, so no ref can lead out of the folder."""
        self.repo, self.ref, self.folder = repo, ref, folder
        self.scope = hashlib.sha256(f"{repo}\0{ref}".encode()).hexdigest()

    @contextmanager
    def held(self):
        """Keep every other process away from the tries of this ref."""
        self.folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        with locked(self.folder / f"{self.scope}.lock", os.O_RDWR | os.O_CREAT):
            yield

    def path(self, record):
        """Return the file of one try."""
        return self.folder / f"{self.scope}-{record['run_id']}-{record['attempt']}.json"

    def load(self):
        """Return every try, and the open one or None. A doubtful record stays and stops."""
        records = []
        for path in sorted(self.folder.glob(f"{self.scope}*.json")):
            record = parse(read_private(path), "record")
            require(self.valid(record) and path == self.path(record), UNKNOWN, "record")
            records.append(record)
        unfinished = [record for record in records if record["phase"] not in FINISHED]
        require(len(unfinished) <= 1, UNKNOWN, "record")
        return records, unfinished[0] if unfinished else None

    def valid(self, record):
        """Tell whether every field is ours, well formed and fits the phase."""
        if not typed(record, RECORD):
            return False
        phase, draft = record["phase"], record["draft_id"]
        return (
            record["version"] == VERSION
            and record["repository"] == self.repo
            and record["ref"] == self.ref
            and number(record["run_id"])
            and number(record["attempt"])
            and record["name"] == reserved_name(record["run_id"], record["attempt"])
            and matches(LOGIN, record["creator"])
            and matches(SHA, record["target"])
            and matches(NONCE, record["nonce"])
            and phase in FINISHED | WITHOUT_DRAFT | WITH_DRAFT
            and (draft is None or number(draft))
            and not (phase in WITHOUT_DRAFT and draft)
            and not (phase in WITH_DRAFT and not draft)
        )

    def update(self, record, **fields):
        """Write the next step down before it is taken, or the end once it was seen."""
        record.update(fields)
        save(self.path(record), record)

    def forget(self, record):
        """Drop a try that never sent anything."""
        self.path(record).unlink()
        sync_folder(self.folder)


def reserved_name(run, attempt):
    """Return a name that is no version and no candidate."""
    return f"rights-try-{run}-{attempt}"


def marker(record):
    """Return what the body of our own draft says."""
    return {key: record[key] for key in ("run_id", "attempt", "nonce")}


def carries(row, record):
    """Tell whether a body is exactly the marker of this attempt."""
    try:
        return same(parse(row.get("body"), "changed"), marker(record))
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
    """One pass: clean an earlier try, or make one draft and remove exactly that."""

    def __init__(self, api, reservation):
        """Keep the host and the recorded attempt together."""
        self.api = api
        self.reservation = reservation

    def admit(self):
        """Give way to a real release that runs, waits or cannot be ruled out."""
        require(night.quiet(self.api.repo), UNKNOWN, night.DEFERRED)

    def write(self, method, route, body=None):
        """Send one write. A lost answer is None and no reason to send it again."""
        try:
            status, answer, _ = self.api.call(method, route, body)
        except Stop:
            return None, {}
        return status, answer if isinstance(answer, dict) else {}

    def create(self, record):
        """Reserve the attempt, then make its private draft."""
        self.admit()
        require(self.api.has_commit(record["target"]), UNKNOWN, "target")
        require(not related(self.api.releases(), record), UNKNOWN, "ambiguous")
        require(self.api.tag(record["name"]) is None, UNKNOWN, "ambiguous")
        self.admit()
        self.reservation.update(record)
        self.reservation.update(record, phase=SENDING)
        status, answer = self.write(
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
        if status == HTTPStatus.FORBIDDEN and answer.get("message") == NO_PERMISSION:
            require(not related(self.api.releases(), record), UNKNOWN, "ambiguous")
            self.reservation.update(record, phase=DENIED)
            raise Stop(CONFLICT, DENIED)
        require(status == HTTPStatus.CREATED, UNKNOWN, "unfinished")
        require(owned(answer, record), UNKNOWN, "changed")
        self.reservation.update(record, phase=CREATED, draft_id=answer["id"])
        self.remove(record, record)
        self.reservation.update(record, phase=VERIFIED)

    def recover(self, record, own):
        """Clean what an older try left and return the word for it, which is never a proof.

        A try that is called again, or an earlier one of the same run, only reads.
        """
        if record["phase"] == RESERVED:
            # Nothing was sent, so nothing can be there; the next pass has its own try.
            self.reservation.forget(record)
            raise Stop(UNKNOWN, "not-tried")
        later = own["run_id"] != record["run_id"] or own["attempt"] > record["attempt"]
        if later:
            run = self.api.get(f"/actions/runs/{record['run_id']}", absent=True)
            require(
                run and same(run.get("id"), record["run_id"]) and run.get("status") == ENDED,
                UNKNOWN,
                "run-not-ended",
            )
        rows = self.api.releases()
        found = related(rows, record)
        require(len(found) <= 1, UNKNOWN, "ambiguous")
        if found:
            require(owned(found[0], record), UNKNOWN, "changed")
            require(later, UNKNOWN, OPEN)
            if record["draft_id"] is None:
                self.reservation.update(record, phase=CREATED, draft_id=found[0]["id"])
            self.remove(record, own)
            self.reservation.update(record, phase=RECOVERED)
            return RECOVERED
        # A renamed draft still carries the nonce.
        require(
            record["draft_id"] or not any(carries(row, record) for row in rows),
            UNKNOWN,
            "changed",
        )
        # The create may still be on its way: no number of empty lists says that it never comes.
        require(record["draft_id"], UNKNOWN, "unsettled")
        # Without write permission the host hides drafts, so an empty list proves nothing.
        require(self.api.writable(), UNKNOWN, "unavailable")
        require(self.gone(record), UNKNOWN, "unfinished")
        # No removal of ours was answered, so somebody else may have removed it.
        self.spend(record, own)
        self.reservation.update(record, phase=ABSENT)
        return ABSENT

    def spend(self, record, own):
        """Note that the try of this pass is used up by an older one and proves no right."""
        if own["name"] != record["name"]:
            self.reservation.update(own, phase=CLEANUP)

    def remove(self, record, own):
        """Remove the recorded draft after a last reading, then confirm that it is gone."""
        found = related(self.api.releases(), record)
        require(all(row["id"] == record["draft_id"] for row in found), UNKNOWN, "ambiguous")
        require(self.api.tag(record["name"]) is None, UNKNOWN, "changed")
        self.admit()
        route = f"/releases/{record['draft_id']}"
        last = self.api.get(route, absent=True)
        require(last and owned(last, record), UNKNOWN, "changed")
        # Before the removal leaves: this pass has its write, however it ends.
        self.spend(record, own)
        self.reservation.update(record, phase=DELETING)
        status, _ = self.write(DELETE, route)
        # Whatever the answer is, the record keeps that the removal was sent.
        require(status == HTTPStatus.NO_CONTENT, UNKNOWN, "unfinished")
        for left in reversed(range(ABSENCE_READS)):
            if self.gone(record):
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


def reservation_of(args):
    """Name the records of this repository and ref, and check which try is meant."""
    ref = os.environ.get("GITHUB_REF", "")
    require(
        matches("refs/heads/[!-~]{1,400}", ref)
        and matches(NUMBER, args.run_id)
        and matches(NUMBER, args.attempt),
        UNKNOWN,
        "invalid-input",
    )
    return Reservation(args.state_dir, args.repo, ref)


def attempt(args):
    """Answer a finished try from its record, clean an earlier one, or try the right once."""
    reservation = reservation_of(args)
    require(matches(LOGIN, args.creator) and matches(SHA, args.target), UNKNOWN, "invalid-input")
    require(os.environ.get(SIDE_EFFECTS) == NONE, UNKNOWN, "not-tried")
    run, count = int(args.run_id), int(args.attempt)
    own = {
        "version": VERSION,
        "repository": args.repo,
        "ref": reservation.ref,
        "run_id": run,
        "attempt": count,
        "creator": args.creator,
        "target": args.target,
        "name": reserved_name(run, count),
        "nonce": secrets.token_hex(32),
        "phase": RESERVED,
        "draft_id": None,
    }
    with reservation.held():
        records, unfinished = reservation.load()
        for record in records:
            if record["name"] == own["name"] and record["phase"] in FINISHED:
                asked = all(record[key] == own[key] for key in ("creator", "target"))
                require(asked, UNKNOWN, "record")
                code = CONFLICT if record["phase"] == DENIED else UNKNOWN
                require(record["phase"] == VERIFIED, code, record["phase"])
                return {"outcome": night.GREEN, "cause": VERIFIED}
        trial = Trial(Api(args.repo), reservation)
        if unfinished:
            raise Stop(UNKNOWN, trial.recover(unfinished, own))
        trial.create(own)
    return {"outcome": night.GREEN, "cause": VERIFIED}


def settle(args):
    """Close the open try of this ref after a person looked; asks and changes no host."""
    reservation = reservation_of(args)
    with reservation.held():
        _, unfinished = reservation.load()
        meant = reserved_name(args.run_id, args.attempt)
        require(unfinished and unfinished["name"] == meant, UNKNOWN, "record")
        reservation.update(unfinished, phase=SETTLED)
    return {"outcome": SETTLED}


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
        require(api.has_commit(item["target"]), UNKNOWN, "target")
        require(writable, CONFLICT, night.DENIED)
        return DIRECT, None, tagged
    # The list can be older than the release itself.
    release = api.get(f"/releases/{found[0]['id']}")
    kept = ("id", "tag_name", "draft", "target_commitish")
    require(all(same(release.get(key), found[0].get(key)) for key in kept), CONFLICT, "changed")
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


def job():
    """Return the run, attempt and head that ask. Only outside a runner may all be unknown."""
    values = [os.environ.get(name) for name in JOB]
    if values == [None] * len(JOB) and RUNNER not in os.environ:
        return {"run_id": None, "attempt": None, "head": None}
    known = all(matches(pattern, os.environ.get(name)) for name, pattern in JOB.items())
    require(known, UNKNOWN, "invalid-input")
    return {"run_id": int(values[0]), "attempt": int(values[1]), "head": values[2]}


def load_evidence(path):
    """Read evidence of an earlier prelude; any other file there is left alone."""
    raw = read_private(path)
    if raw is None:
        return None
    record = parse(raw, "evidence")
    require(typed(record, EVIDENCE) and record["version"] == VERSION, UNKNOWN, "evidence")
    return record


def prelude(args):
    """Choose the way and record it. Only an earlier receipt of this very run is replaced."""
    asking = job()
    item, digest = load_candidate(args.candidate)
    with locked(args.evidence.parent, os.O_RDONLY | os.O_DIRECTORY):
        earlier = load_evidence(args.evidence)
        if earlier:
            ours = {"repository": args.repo, "candidate": digest, "run_id": asking["run_id"]}
            proven = asking["run_id"] and all(earlier[key] == ours[key] for key in ours)
            require(proven, UNKNOWN, "evidence")
            args.evidence.unlink()
        record = publication(args.repo, item, digest, asking)
        try:
            save(args.evidence, record, fresh=True)
        except FileExistsError:
            raise Stop(UNKNOWN, "evidence") from None
    return chosen(record)


def recheck(args):
    """Confirm the recorded way directly before the caller's write, for the same job only."""
    asking = job()
    earlier = load_evidence(args.evidence)
    require(earlier, UNKNOWN, "evidence")
    item, digest = load_candidate(args.candidate)
    record = publication(args.repo, item, digest, asking)
    require(same(record, earlier), CONFLICT, "way-changed")
    return chosen(record)


def publication(repo, item, digest, asking):
    """Read the host and return the receipt of its present state for this job."""
    way, release_id, tagged = choose(Api(repo), item)
    return asking | {
        "version": VERSION,
        "repository": repo,
        "candidate": digest,
        "way": way,
        "latest": item["latest"] if way == DIRECT else None,
        "release_id": release_id,
        "version_tag_present": tagged is not None,
    }


def chosen(record):
    """Show the way, and Latest where the caller creates the release."""
    answer = {"outcome": night.GREEN, "way": record["way"]}
    return answer | ({"latest": record["latest"]} if record["way"] == DIRECT else {})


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
        SETTLE: ("state-dir", "run-id", "attempt"),
        PRELUDE: ("candidate", "evidence"),
        RECHECK: ("candidate", "evidence"),
    }
    helps = {
        TRY: "make one private draft and remove it, or clean an ended try; "
        f"not tried unless {SIDE_EFFECTS} is {NONE}",
        SETTLE: "for a person: close the open try of GITHUB_REF. " + LOOK,
        PRELUDE: "choose the way of the publication and record it; writes nothing at the host",
        RECHECK: "confirm the recorded way directly before the publication; writes nothing",
    }
    for command, names in options.items():
        text = helps[command]
        sub = commands.add_parser(command, help=text, description=text, allow_abbrev=False)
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
    """Print one fixed answer: 0 is done as asked, 1 a conflict or denial, 2 not known."""
    command = None
    try:
        args = arguments()
        command = args.command
        run = {TRY: attempt, SETTLE: settle, PRELUDE: prelude, RECHECK: recheck}[command]
        answer, code = run(args), 0
    except Stop as stop:
        code = stop.code
        outcome = "red" if code == CONFLICT else "missing"
        answer = {"outcome": outcome, "cause": stop.cause}
        if command == TRY and stop.cause in LEFTOVER:
            answer["look"] = (WAIT if stop.cause == OPEN else "") + LOOK
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        answer, code = {"outcome": "missing", "cause": "unavailable"}, UNKNOWN
    sys.stdout.write(json.dumps(answer, sort_keys=True) + "\n")
    return code


if __name__ == "__main__":
    sys.exit(main())
