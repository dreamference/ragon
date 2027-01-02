"""Keep and find the compiled programs of a release target in the host's run uploads.

lookup  answers "use" only if the six questions of the release contract are all answered yes:
        1 made by a release workflow, started by hand here, on main or a release branch
        2 made on this commit, or on one of its ancestors once the shown ID names no commit
        3 its build job ended green in the attempt that uploaded it
        4 the upload is whole, safe, and younger than 14 days
        5 name, target, version and all three parts are the ones worked out here
        6 made, and wanted, on a machine of the host with a known image version
        Anything else answers "build" with the number of the question.
write   stores the programs this job has just compiled, or answers "skip".

Both print one JSON object and exit 0; the reason for a "build" or "skip" is on standard error.
Exit 2 means that the arguments were wrong. The host's token is read from BUILD_STORE_TOKEN.
Call it with the environment of the build: the values of the declared names count as settings.
"""

# ruff: noqa: PLR2004 - words of the host and of the archive are clearest where they are compared

import argparse
import contextlib
import copy
import hashlib
import json
import os
import re
import secrets
import shutil
import stat
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path
from types import SimpleNamespace

import build_fingerprint

TOKEN = "BUILD_STORE_TOKEN"
LIFE = 14 * 86400
LIVE_ENTRIES = 30
WORKFLOWS = {"release.yml", "release-candidate.yml"}
BRANCH = re.compile(r"main|release/[0-9]+(\.[0-9]+)+")
BUILD = "build"  # the role of a job that compiles, and the answer that asks for one
LOOKUP = "lookup"
HOSTED = "hosted"
COMMIT = re.compile(r"[0-9a-f]{40}([0-9a-f]{24})?")
CHECKS = {"declared_checkout", "clean_environment", "offline_compile", "declared_dependencies"}
PARTS = ("source", "settings", "machine")
FORM = 1  # the form that build_fingerprint.py writes
# A call that leaves its settings out is held to these, never to what the file says. It is heard
# only where the shown ID names no commit any more.
LEFT_OUT = {"target": "linux-x64", "features": "web", "profile": "release"}
# An answer may say whose it is, in our words or the host's; then it must be the one asked for.
NAMES = {
    "run": ("run", "run_id"),
    "attempt": ("attempt", "run_attempt"),
    "job": ("job", "job_id", "id"),
}

LIST = "build-list.json"
SUMS = "SHA256SUMS"
PROGRAMS = "programs"
SUM_LINE = re.compile(r"([0-9a-f]{64})  (programs/.+)")
# Names that mean the same file on every system: no separator, drive, stream or device of Windows.
PART = re.compile(r"(?!.*[. ]$)[A-Za-z0-9._+@-][A-Za-z0-9._+@ -]*")
DEVICE = re.compile(r"(con|prn|aux|nul|com[0-9]|lpt[0-9])(\..*)?")
MODE_SHIFT = 16
ENCRYPTED = 1
PROGRAM_MODE = 0o755
FILE_MODE = 0o644

MIB = 1 << 20
MAX_ANSWER = 16 * MIB
MAX_PACKED = 1024 * MIB
MAX_UNPACKED = 3072 * MIB
MAX_MEMBERS = 5000
MAX_PAGES = 1000
MAX_REDIRECTS = 3
OK, CREATED = 200, 201
MOVED = {301, 302, 303, 307, 308}
SILENCE_S = 30
WHOLE_S = 1200
LOOPBACK = {"localhost", "127.0.0.1", "::1"}

OWNER = "owner"
LOCK_AT = 1 << 20  # beyond the text of the file: a lock on Windows also stops readers


class DoubtError(Exception):
    """A question that was not answered yes, with a reason in words of our own."""

    def __init__(self, question, reason):
        """Keep the number beside the reason."""
        super().__init__(reason)
        self.question = question


def require(answer, reason):
    """Stop unless the answer is exactly yes."""
    if answer is not True:
        raise ValueError(reason)


@contextlib.contextmanager
def asking(question, reason):
    """Turn every error below into a doubt about this question, without the error's own text."""
    try:
        yield
    except DoubtError:
        raise
    except Exception:  # noqa: BLE001 - whatever goes wrong here, the answer is to build
        raise DoubtError(question, reason) from None


def number(value):
    """Accept a positive whole number and nothing that only looks like one."""
    require(type(value) is int and value > 0, "not a number")
    return value


def once(pairs):
    """Refuse an object that gives one key twice."""
    table = dict(pairs)
    require(len(table) == len(pairs), "repeated key")
    return table


def read_json(data):
    """Read one JSON object."""
    table = json.loads(data, object_pairs_hook=once)
    require(isinstance(table, dict), "not an object")
    return table


def canonical(table):
    """Write JSON so that equal text means equal values of equal type."""
    return json.dumps(table, sort_keys=True)


def about(answer, **asked):
    """Refuse an answer that names another run, attempt or job than the one asked for."""
    for kind, value in asked.items():
        for name in NAMES[kind]:
            require(canonical(answer.get(name, value)) == canonical(value), "another answer")
    return answer


class WholeLines:
    """The stream of an answer; a line that the end of the stream cuts off is an error."""

    def __init__(self, stream):
        """Stand before the stream."""
        self.stream = stream

    def __getattr__(self, name):
        """Leave all else to the stream."""
        return getattr(self.stream, name)

    def readline(self, *limit):
        """Read one line with its end."""
        line = self.stream.readline(*limit)
        require(line.endswith(b"\n"), "cut off")
        return line


def promised(answer):
    """Return the length an answer promises, or None if it comes in chunks with a last one."""
    lengths = answer.headers.get_all("Content-Length") or []
    coding = [value.lower() for value in answer.headers.get_all("Transfer-Encoding") or []]
    if coding:
        require(coding == ["chunked"] and not lengths, "framing")
        answer.fp = WholeLines(answer.fp)
        return None
    require(len(lengths) == 1 and re.fullmatch(r"[0-9]{1,18}", lengths[0]) is not None, "framing")
    return int(lengths[0])


class NoRedirect(urllib.request.HTTPRedirectHandler):
    """Hand a redirect back as an error, so that no header travels along by itself."""

    def redirect_request(self, *_):
        """Never follow."""
        return


class Host:
    """The uploads and runs of one repository, asked without a proxy."""

    def __init__(self, url, repository, token):
        """Remember where to ask; the token is for this address only."""
        self.token = token
        self.base = f"{url.rstrip('/')}/repos/{repository}"
        self.local = urllib.parse.urlsplit(url).scheme == "http"
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect)
        self.end = time.monotonic() + WHOLE_S

    def open(self, url, *, token=True, **request):
        """Send one request."""
        require(safe_url(url, self.local), "address")
        ask = urllib.request.Request(url, **request)
        if token and self.token:
            ask.add_unredirected_header("Authorization", f"Bearer {self.token}")
        return self.opener.open(ask, timeout=SILENCE_S)

    def chunks(self, answer, limit):
        """Read a whole answer, up to a size and within the time for the whole command."""
        length, size = promised(answer), 0
        while data := answer.read1(MIB):
            size += len(data)
            require(size <= limit and time.monotonic() < self.end, "too much")
            yield data
        require(length is None or size == length, "cut off")

    def json(self, path):
        """Read one JSON answer."""
        with self.open(self.base + path) as answer:
            require(answer.status == OK, "status")
            return read_json(b"".join(self.chunks(answer, MAX_ANSWER)))

    def download(self, entry, target):
        """Save an upload and return its sum; the host may send us elsewhere, without the token."""
        url = f"{self.base}/artifacts/{entry}/zip"
        for hop in range(MAX_REDIRECTS + 1):
            try:
                answer = self.open(url, token=not hop)
                break
            except urllib.error.HTTPError as away:
                with away:
                    require(away.code in MOVED, "status")
                    url = urllib.parse.urljoin(url, away.headers["Location"] or "")
        else:
            raise ValueError("redirects")
        total = hashlib.sha256()
        with answer, target.open("xb") as file:
            require(answer.status == OK, "status")
            for data in self.chunks(answer, MAX_PACKED):
                total.update(data)
                file.write(data)
        return total.hexdigest()

    def upload(self, body, size, **fields):
        """Offer one upload under a name that must be free."""
        query = urllib.parse.urlencode(fields)
        headers = {
            "Content-Type": "application/zip",
            "Content-Length": str(size),
            "If-None-Match": "*",
        }
        url = f"{self.base}/artifacts?{query}"
        with self.open(url, data=body, headers=headers, method="POST") as answer:
            require(answer.status == CREATED, "status")
            for _ in self.chunks(answer, MAX_ANSWER):
                pass

    def inventory(self):
        """List every record of the store; page numbers must rise, so a circle is an error."""
        records, page = [], 1
        while page is not None:
            require(page <= MAX_PAGES and time.monotonic() < self.end, "pages")
            answer = self.json(f"/artifacts?page={page}")
            require(isinstance(answer["artifacts"], list), "records")
            records += answer["artifacts"]
            following = answer["next_page"]
            require(following is None or number(following) > page, "pages")
            page = following
        return records

    def job(self, run, attempt, job):
        """Read a job in one attempt of its run."""
        path = f"/runs/{number(run)}/attempts/{number(attempt)}/jobs/{number(job)}"
        return about(self.json(path), run=run, attempt=attempt, job=job)

    def run(self, run):
        """Read a run; its own number may also be given as its id."""
        answer = about(self.json(f"/runs/{number(run)}"), run=run)
        require(canonical(answer.get("id", run)) == canonical(run), "another answer")
        return answer


def safe_url(url, local):
    """Allow an encrypted address, or a plain one on this machine if we started from one."""
    address = urllib.parse.urlsplit(url)
    plain = local and address.scheme == "http" and address.hostname in LOOPBACK
    named = bool(address.hostname) and address.username is None and address.password is None
    return named and (plain or address.scheme == "https")


class Clock:
    """The clock file, read again for each look."""

    def __init__(self, path):
        """Take the first reading."""
        self.path = Path(path)
        self.last = 0
        self.young(None)

    def young(self, compiled_at):
        """Require a clock that never goes back and programs of less than 14 days."""
        text = self.path.read_text(encoding="ascii").strip()
        require(re.fullmatch(r"[0-9]{1,12}", text) is not None, "clock")
        now = int(text)
        require(now >= self.last, "the clock went back")
        self.last = now
        if compiled_at is not None:
            require(type(compiled_at) is int and 0 <= now - compiled_at < LIFE, "age")


def image(args):
    """Name the host's image this job runs on."""
    require(args.runner == HOSTED and bool(os.environ.get("ImageOS")), "machine")  # noqa: SIM112
    version = os.environ.get("ImageVersion")  # noqa: SIM112 - the host spells it so
    require(bool(version), "image version")
    return version


def worked_out(args):
    """Work the fingerprint out from this call alone, and prove that the file says the same.

    Returns it with the version, and whether the shown ID still names the commit.
    """
    given = {key: getattr(args, key) for key in LEFT_OUT}
    left_out = args.shown_id is None and set(given.values()) == {None}
    where = SimpleNamespace(
        repo=args.repo,
        commit=args.commit,
        version=args.version,
        shown_id=args.shown_id,
        **(LEFT_OUT if left_out else given),
    )
    source, files, shown, names, commands = build_fingerprint.sources(where)
    if shown:
        require(args.shown_id == f"{args.version}+g{args.commit[:12]}", "shown id")
    parts = {
        "source": source,
        "settings": build_fingerprint.settings(where, shown, names),
        "machine": build_fingerprint.machine_id(commands),
    }
    name = build_fingerprint.digest(*(parts[part] for part in PARTS))
    expected = parts | {"form": FORM, "target": where.target, "name": name, "files": files}
    table = read_json(Path(args.fingerprint).read_bytes())
    require(canonical(table) == canonical(expected), "fingerprint")
    return expected | {"version": args.version}, names_commit(shown, args)


def names_commit(shown, args):
    """Say whether the programs show their commit; if so, no other commit may use them.

    Only when the list leaves the shown ID out, and the ID given is one of the sources, may an
    approved ancestor serve. A call without an ID is then held to the list alone.
    """
    of_sources = re.escape(args.version) + r"\+b[0-9a-f]{12}"
    return shown or not (args.shown_id is None or re.fullmatch(of_sources, args.shown_id))


def release_run(run, repository):
    """Ask question 1 about a run."""
    require(run["repository"] == repository, "repository")
    require(run["workflow"] in WORKFLOWS and run["event"] == "workflow_dispatch", "workflow")
    require(BRANCH.fullmatch(run["branch"]) is not None, "branch")


def known_machine(job, version):
    """Ask question 6 about a job; equal parts already mean an equal image."""
    require(job["hosted"] is True and job["image_version"] == version, "machine")


# The archive.


def relative(name):
    """Split the path of a program, if it means the same everywhere."""
    parts = name.split("/")
    for part in parts:
        require(PART.fullmatch(part) is not None, "path")
        require(DEVICE.fullmatch(part.lower()) is None, "path")
    return parts


def register(seen, name, kind):
    """Refuse a path given twice, in two spellings, or as both a file and a folder."""
    parts = relative(name)
    for depth in range(1, len(parts)):
        above = "/".join(parts[:depth])
        require(seen.setdefault(above.lower(), (above, "folder")) == (above, "folder"), "path")
    known = seen.get(name.lower())
    require(known is None or (kind == "folder" and known == (name, kind)), "path")
    seen[name.lower()] = name, kind


def members(archive):
    """Check every name, kind and stated size before a single byte is unpacked."""
    infos = archive.infolist()
    require(len(infos) <= MAX_MEMBERS, "members")
    require(len({info.orig_filename for info in infos}) == len(infos), "a name twice")
    require(sum(info.file_size for info in infos) <= MAX_UNPACKED, "size")
    seen = {}
    for info in infos:
        name = info.orig_filename
        kind = "folder" if name.endswith("/") else "file"
        form = stat.S_IFMT(info.external_attr >> MODE_SHIFT)
        require(form in {0, stat.S_IFDIR if kind == "folder" else stat.S_IFREG}, "kind")
        require(not info.flag_bits & ENCRYPTED, "encrypted")
        if kind == "folder":
            require(info.file_size == 0, "folder")
            name = name[:-1]
        else:
            require(name in {LIST, SUMS} or name.startswith(PROGRAMS + "/"), "place")
        require(name.partition("/")[0] in {LIST, SUMS, PROGRAMS}, "place")
        register(seen, name, kind)
    return infos


def opened(archive, info):
    """Open a member for one byte more than it states, so that a longer one is seen and no more."""
    longer = copy.copy(info)
    longer.file_size += 1
    return archive.open(longer)


def small(archive, name):
    """Read one of the two texts of an entry."""
    info = archive.getinfo(name)
    require(info.file_size <= MAX_ANSWER, "size")
    with opened(archive, info) as source:
        data = source.read()
    require(len(data) == info.file_size, "size")
    return data


def sums_of(data):
    """Read the sums of the programs."""
    lines = data.decode("ascii").splitlines()
    pairs = [SUM_LINE.fullmatch(line).group(2, 1) for line in lines]
    table = once(pairs)
    require(bool(table), "no program")
    return table


def transfer(source, target):
    """Copy a stream and return its sum and size."""
    total, size = hashlib.sha256(), 0
    while data := source.read(MIB):
        total.update(data)
        target.write(data)
        size += len(data)
    return total.hexdigest(), size


def unpack(package, folder):
    """Write the programs into a new folder and return the list that came with them."""
    with zipfile.ZipFile(package) as archive:
        infos = members(archive)
        sums = sums_of(small(archive, SUMS))
        files = [info for info in infos if info.orig_filename.startswith(PROGRAMS + "/")]
        files = [info for info in files if not info.orig_filename.endswith("/")]
        require({info.orig_filename for info in files} == sums.keys(), "sums")
        folder.mkdir()
        for info in files:
            target = folder.parent / info.orig_filename
            target.parent.mkdir(parents=True, exist_ok=True)
            with opened(archive, info) as source, target.open("xb") as file:
                found = transfer(source, file)
            require(found == (sums[info.orig_filename], info.file_size), "sum")
            runs = (info.external_attr >> MODE_SHIFT) & stat.S_IXUSR
            target.chmod(PROGRAM_MODE if runs else FILE_MODE)
        return small(archive, LIST)


def survey(programs):
    """Say what stands at a folder and below it; only real folders and files may."""

    def stop(error):
        raise error

    paths = [programs]
    for above, below, files in os.walk(programs, onerror=stop):
        paths += [Path(above, name) for name in below + files]
    found = {path: path.lstat() for path in paths}
    for form in found.values():
        # A junction of Windows is a folder that leads elsewhere.
        leads = getattr(form, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
        folder = stat.S_ISDIR(form.st_mode) and not leads
        require(folder or stat.S_ISREG(form.st_mode), "neither file nor folder")
    require(stat.S_ISDIR(found[programs].st_mode), "not a folder")
    return found


def unchanged(before, after):
    """Compare two surveys: the same files and folders, and none of them touched between."""
    marks = ("st_mode", "st_dev", "st_ino", "st_size", "st_mtime_ns", "st_ctime_ns")
    old, new = (
        {path: [getattr(form, mark) for mark in marks] for path, form in found.items()}
        for found in (before, after)
    )
    return old == new


def pack(stream, programs, entry, seen):
    """Write programs, sums and list into one archive that the reader above would take.

    Each file must be the one seen at the start of the command, and so must the folder at the end.
    """
    lines, size = [], 0
    with zipfile.ZipFile(stream, "w", zipfile.ZIP_DEFLATED) as archive:
        for path, form in sorted(seen.items()):
            if stat.S_ISDIR(form.st_mode):
                continue
            size += form.st_size
            require(size <= MAX_UNPACKED, "size")
            name = f"{PROGRAMS}/{path.relative_to(programs).as_posix()}"
            info = zipfile.ZipInfo(name)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            mode = PROGRAM_MODE if form.st_mode & stat.S_IXUSR else FILE_MODE
            info.external_attr = (stat.S_IFREG | mode) << MODE_SHIFT
            info.file_size = form.st_size
            with path.open("rb") as source, archive.open(info, "w") as target:
                require(os.path.samestat(form, os.fstat(source.fileno())), "another file")
                found, length = transfer(source, target)
            require(length == form.st_size, "the program changed")
            lines.append(f"{found}  {name}\n")
        require(unchanged(seen, survey(programs)), "the programs changed")
        archive.writestr(zipfile.ZipInfo(SUMS), "".join(lines))
        archive.writestr(zipfile.ZipInfo(LIST), canonical(entry))
    with zipfile.ZipFile(stream) as archive:
        members(archive)
        sums_of(small(archive, SUMS))
        small(archive, LIST)
    size = stream.seek(0, os.SEEK_END)
    require(size <= MAX_PACKED, "size")
    stream.seek(0)
    return size


# The folder a look-up works in, beside the output.


def lock(file):
    """Take the lock of an owner file, or fail at once if its run is alive."""
    if os.name == "nt":
        import msvcrt

        file.seek(LOCK_AT)
        msvcrt.locking(file.fileno(), msvcrt.LK_NBLCK, 1)
    else:
        import fcntl

        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)


def prefix_of(output):
    """Start the names of the work folders of one output."""
    return f".{output.name}.build-store-"


def sweep(output):
    """Remove what a stopped look-up for this output left: its own words in it, and no lock."""
    for folder in list(output.parent.iterdir()):
        if not folder.name.startswith(prefix_of(output)):
            continue
        with contextlib.suppress(OSError, ValueError):
            owner = folder / OWNER
            require(stat.S_ISDIR(folder.lstat().st_mode), "not ours")
            require(stat.S_ISREG(owner.lstat().st_mode), "not ours")
            with owner.open("r+b") as file:
                require(file.read(MAX_ANSWER) == claim(folder, output), "not ours")
                lock(file)
            shutil.rmtree(folder)


def claim(folder, output):
    """Say whose a work folder is; the words fit no other folder and no other output."""
    return f"build_store.py\n{folder.name}\n{output}\n".encode("utf-8", "surrogateescape")


@contextlib.contextmanager
def workspace(output):
    """Give a locked work folder beside the output, and take it away again."""
    folder = output.parent / (prefix_of(output) + secrets.token_hex(8))
    folder.mkdir(mode=0o700)
    try:
        with (folder / OWNER).open("xb") as file:
            lock(file)
            file.seek(0)
            file.write(claim(folder, output))
            file.flush()
            yield folder
    finally:
        shutil.rmtree(folder, ignore_errors=True)


# The two commands.


def judge(store, record):
    """Ask the questions about one record that need no download."""
    with asking(1, "the run that made the entry is not a release run of this repository"):
        run = store.host.run(record["run"])
        release_run(run, store.args.repository)
    with asking(2, "the entry was not made on this commit or an ancestor that may serve it"):
        require(COMMIT.fullmatch(run["commit"]) is not None, "commit")
        require(run["commit"] == store.args.commit or not store.names_commit, "commit")
        line = ("merge-base", "--is-ancestor", run["commit"], store.args.commit)
        build_fingerprint.git(store.args.repo, *line, label="history")
    with asking(3, "the build job of the entry did not end green in the uploading attempt"):
        require(number(record["attempt"]) <= number(run["attempt"]), "attempt")
        job = store.host.job(record["run"], record["attempt"], record["job"])
        require(job["role"] == BUILD and job["conclusion"] == "success", "job")
    with asking(6, "the entry was not made on a known image of the host"):
        known_machine(job, store.image)
    with asking(4, "the entry ran out or its record is damaged"):
        require(record["expired"] is False, "expired")
        require(re.fullmatch(r"sha256:[0-9a-f]{64}", record["digest"]) is not None, "digest")


def fetch(store, record, output):
    """Ask the questions about the bytes, and make the output as the very last step."""
    with (
        asking(4, "the upload is missing, damaged, unsafe or too old, or has no room here"),
        workspace(output) as folder,
    ):
        package = folder / "upload"
        found = store.host.download(number(record["id"]), package)
        require(record["digest"] == f"sha256:{found}", "digest")
        ready = folder / PROGRAMS
        text = unpack(package, ready)
        with asking(5, "the list of the entry is not the one worked out here"):
            entry = read_json(text)
            compiled_at = entry["compiled_at"]
            require(
                canonical(entry) == canonical(store.expected | {"compiled_at": compiled_at}), "list"
            )
        store.clock.young(compiled_at)
        require(not os.path.lexists(output), "the output exists")
        ready.rename(output)


def prepare(args, token):
    """Ask what this job can answer about itself, for both commands."""
    with asking(6, "this job does not run on a known image of the host"):
        version = image(args)
        host = Host(args.host_url, args.repository, token)
        job = host.job(args.run, args.attempt, args.job)
        known_machine(job, version)
    with asking(5, "the fingerprint is not the one of this commit and machine"):
        expected, commit_named = worked_out(args)
    with asking(4, "the clock cannot be read"):
        clock = Clock(args.clock)
    return SimpleNamespace(
        args=args,
        image=version,
        host=host,
        job=job,
        expected=expected,
        names_commit=commit_named,
        clock=clock,
    )


def candidates(records, name):
    """Pick the uploads of a name, newest first, and say of each if its records agree.

    An upload may stand on two pages, and under another name too, but every record of its number
    must then tell the same about it.
    """
    stories, named = {}, {}
    for record in records:
        if isinstance(record, dict):
            upload = str(record.get("id"))
            story = canonical({key: record[key] for key in record if key != "name"})
            stories.setdefault(upload, set()).add(story)
            if record.get("name") == name:
                named[upload] = record

    # The host counts its uploads upwards. A record without a usable number comes last.
    def place(upload):
        return named[upload]["id"] if type(named[upload].get("id")) is int else 0

    return [
        (named[upload], len(stories[upload]) == 1)
        for upload in sorted(named, key=place, reverse=True)
    ]


def lookup(args, token):
    """Use the newest entry that passes; the question shown is that of the newest one."""
    output = Path(os.path.abspath(args.output))  # noqa: PTH100 - a link is not followed
    with asking(4, "the output folder exists already or cannot be made"):
        sweep(output)
        require(not os.path.lexists(output), "output")
    store = prepare(args, token)
    name = f"built-{store.expected['target']}-{store.expected['name']}"
    with asking(5, "the list of entries cannot be read"):
        newest = candidates(store.host.inventory(), name)
    first = DoubtError(5, "there is no entry of this name")
    for index, (record, agreed) in enumerate(newest):
        try:
            with asking(3, "the records of the upload contradict each other"):
                require(agreed, "records")
            judge(store, record)
            fetch(store, record, output)
            return {"decision": "use"}
        except DoubtError as doubt:
            if not index:
                first = doubt
    raise first


def write(args, token):
    """Store what this job has compiled, as its last step."""
    with asking(0, "only programs compiled by this job after four green checks are stored"):
        require(args.origin == "built", "origin")
        checks = read_json(Path(args.checks).read_bytes())
        require(canonical(checks) == canonical(dict.fromkeys(CHECKS, True)), "checks")
    programs = Path(args.programs)
    with asking(0, "the programs are not in a real folder of real files"):
        seen = survey(programs)
    store = prepare(args, token)
    with asking(0, "only the running build job of a release run stores programs"):
        run = store.host.run(args.run)
        release_run(run, args.repository)
        require(run["commit"] == args.commit and number(run["attempt"]) == args.attempt, "run")
        require(store.job["role"] == BUILD and store.job["conclusion"] is None, "job")
    name = f"built-{store.expected['target']}-{store.expected['name']}"
    with asking(0, "the programs are too old or the clock is wrong"):
        store.clock.young(args.compiled_at)
    with asking(0, "the store is full, has this name already, or cannot be counted"):
        living = [record for record in store.host.inventory() if record["expired"] is not True]
        names = [record["name"] for record in living]
        require(name not in names, "name")
        same = [other for other in names if other.rpartition("-")[0] == name.rpartition("-")[0]]
        require(len(same) < LIVE_ENTRIES, "full")
    with (
        asking(0, "the programs cannot be packed or the upload failed"),
        tempfile.TemporaryFile() as stream,
    ):
        entry = store.expected | {"compiled_at": args.compiled_at}
        size = pack(stream, programs, entry, seen)
        store.clock.young(args.compiled_at)
        fields = {"run": args.run, "attempt": args.attempt, "job": args.job}
        store.host.upload(stream, size, name=name, **fields, expires_at=args.compiled_at + LIFE)
    return {"decision": "stored"}


def matching(pattern):
    """Make an argument type that takes only text of this form."""

    def check(text):
        if not re.fullmatch(pattern, text):
            raise ValueError
        return text

    return check


def host_url(text):
    """Take an address that may be given a token."""
    address = urllib.parse.urlsplit(matching(r"[!-~]+")(text))
    if address.query or address.fragment or not safe_url(text, local=True):
        raise ValueError
    return text


def positive(text):
    """Take a positive whole number."""
    return int(matching(r"[1-9][0-9]{0,18}")(text))


def arguments(words):
    """Read the command line; a wrong one never has its values repeated."""
    parser = build_fingerprint.ArgumentParser(
        description=__doc__,
        allow_abbrev=False,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    commands = parser.add_subparsers(dest="command", required=True)
    for name, action in ((LOOKUP, lookup), ("write", write)):
        command = commands.add_parser(name, allow_abbrev=False, description=action.__doc__)
        command.set_defaults(action=action)
        option = command.add_argument
        option("--host-url", type=host_url, required=True, help="https, or http on this machine")
        repository = matching(r"(?!\.)[A-Za-z0-9_.-]+/(?!\.)[A-Za-z0-9_.-]+")
        option("--repository", type=repository, required=True, help="OWNER/REPO")
        option("--repo", required=True, help="checkout with its whole history")
        option("--commit", type=matching(COMMIT.pattern), required=True, help="full commit")
        option("--version", type=matching(r"\S+"), required=True)
        option("--target", help="with the next three: the settings of this build; give all")
        option("--features", help="as given to build_fingerprint.py")
        option("--profile", help="as given to build_fingerprint.py")
        option("--shown-id", help="ID that the programs show: VERSION+g and 12 of the commit")
        option("--fingerprint", required=True, help="output of build_fingerprint.py --explain")
        option("--clock", required=True, help="file with the time in Unix seconds, read again")
        for field in ("run", "attempt", "job"):
            option("--" + field, type=positive, required=True, help="of the calling job")
        option("--runner", choices=(HOSTED, "own"), default="own")
        if name == LOOKUP:
            option("--output", required=True, help="folder to make; it must not exist")
        else:
            option("--programs", required=True, help="folder with the compiled programs")
            option("--compiled-at", type=positive, required=True, help="Unix seconds")
            option("--origin", choices=("built", "reused"))
            option("--checks", help="JSON with the four checks, each true")
    options = [word.partition("=")[0] for word in words if word.startswith("--")]
    if len(set(options)) != len(options):
        raise build_fingerprint.FingerprintError("repeated argument")
    return parser.parse_args(words)


def main():
    """Print one decision."""
    # Before anything else: no program started from here may find the token.
    token = os.environ.pop(TOKEN, None)
    args = arguments(sys.argv[1:])
    try:
        answer = args.action(args, token)
    except DoubtError as doubt:
        sys.stderr.write(f"{doubt}\n")
        answer = {"decision": "skip"}
        if args.command == LOOKUP:
            answer = {"decision": BUILD, "question": doubt.question}
    sys.stdout.write(json.dumps(answer) + "\n")


if __name__ == "__main__":
    try:
        main()
    except build_fingerprint.FingerprintError as exc:
        sys.stderr.write(f"{exc}\n")
        sys.exit(2)
