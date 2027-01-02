"""Try signing keys on a made-up file; read lesser evidence for rights that cannot be tried.

Exit 0: every row is green, or is fresh "not tried" evidence its policy accepts. Exit 1: a right was
denied, with a proof of that, or the policy stops on "not tried". Exit 2: no trustworthy answer, and
no receipt of this run when the program itself was stopped or refused its input. A receipt that
exists is never replaced.

The folder .local/state/release-rights in the home folder keeps what must outlive a run: each upload
that may have been sent, and the latest time seen. Nothing here removes it.
"""

import base64
import errno
import hashlib
import io
import ipaddress
import json
import os
import posixpath
import re
import secrets
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import time
import zipfile
from contextlib import contextmanager, suppress
from datetime import UTC, datetime, timedelta
from http import HTTPStatus
from http.client import HTTPConnection, HTTPException, HTTPSConnection
from pathlib import Path
from typing import NamedTuple
from urllib.parse import unquote, urlsplit

import rights_image as image
import rights_night as night

try:
    import fcntl
    import resource
except ImportError:  # Windows: no lock and no open folder handle; main() refuses to start
    fcntl = resource = None

FIXTURE = b"release-rights fixture\n"
MAX_AGE = timedelta(hours=24)
MAX_TOOL_SECONDS = 600
MAX_FILE = 1024 * 1024
PREFIX = "rights-evidence-"
OWNER = "owner"
TOOL = "tool"
STATE = ".local/state/release-rights"
# Signs nothing and is never the program that signed: a signature is judged by this one alone.
VERIFIER = Path("/usr/bin/openssl")
RUNTIME_TOKEN = "ACTIONS_RUNTIME_TOKEN"
NOT_TRIED = "not-tried"
MISSING = "missing"
UNAVAILABLE = "unavailable"
NO_EVIDENCE = "missing-evidence"
NO_INPUT = "missing-input"
NO_ADAPTER = "no-adapter"
NATIVE_CHECK = "native-check-owed"
ALREADY = "already-attempted"
SET_BACK = "clock-set-back"
TOOL_FAILED = "tool-failed"
DIFFERS = "evidence-differs"
NO_CONTROL = "control-not-proven"
NO_CREDENTIAL = "credential-not-proven"
CONTROL = "control"
RED = "red"
ACCEPT = "accept"
ARTIFACT = "artifact"
# The only codes that mean a missing grant, for each kind of row. A bad token is none.
DENIALS = {
    ARTIFACT: {"DENIED", "insufficient_scope"},
    "nt": {"DENIED", "insufficient_scope", "write_package"},
}
HINTS = {NO_CREDENTIAL: ": look at the credential, not at the grant"}
NT, SSH, JETBRAINS, WINDOWS = "nt", "ssh", "jetbrains", "windows"
LINUX = "linux"
HTTP, HTTPS = "http", "https"
ED25519 = "ssh-ed25519"
ED25519_HEADER = bytes.fromhex("302a300506032b6570032100")  # the fixed start of its public key form

# Key, password, and the public half with the name under which a signing tool receives it.
SETS = {
    JETBRAINS: (
        "JETBRAINS_PRIVATE_KEY",
        "JETBRAINS_PRIVATE_KEY_PASSWORD",
        ("JETBRAINS_CERTIFICATE_CHAIN", "RIGHTS_CERTIFICATE"),
    ),
    "apple": (
        "APPLE_DEVELOPER_ID_P12",
        "APPLE_DEVELOPER_ID_P12_PASSWORD",
        ("APPLE_TEAM_ID", "RIGHTS_TEAM"),
    ),
    WINDOWS: ("WINDOWS_SIGNING_PFX", "WINDOWS_SIGNING_PASSWORD", None),
}
RELEASE_KEY = "RELEASE_SIGNING_KEY"
SIGNING = {RELEASE_KEY, *(name for entry in SETS.values() for name in entry[:2])}
# The only slots whose value a read may carry to a service. Every other slot stays here whatever its
# value looks like: the notary key too, until something signs a short-lived assertion with it.
TOKENS = {
    "GITHUB_TOKEN",
    "HOMEBREW_TAP_TOKEN",
    "JETBRAINS_MARKETPLACE_TOKEN",
    "OVSX_PAT",
    "SCOOP_BUCKET_TOKEN",
    "VSCE_PAT",
    "WINGET_TOKEN",
}
# All that a tool sees of our environment, apart from what its probe hands over.
CHILD_ENVIRONMENT = ("PATH", "LANG", "LC_ALL", "LC_CTYPE", "TZ")

NAME = r"[A-Za-z0-9][A-Za-z0-9._:@/-]*"
SLUG = r"[a-z0-9][a-z0-9-]*"
# Neither a user name, a fragment nor a control character.
URL = r"[\x21\x22\x24-\x3f\x41-\x7e]+"
PLAN = {
    "line": NAME,
    "settings_digest": "[a-f0-9]{64}",
    "run": "[1-9][0-9]*",
    "attempt": "[1-9][0-9]*",
}
# A read at the host of the row that tells whose credential this is: a top-level field and its text.
CONTROLS = {"path": r"/[A-Za-z0-9._~:@/-]*", "field": "[A-Za-z_][A-Za-z0-9_]*", "expected": ".+"}
ROW = {"id": SLUG, "target": NAME, "environment": NAME, "credential": "[A-Z][A-Z0-9_]*"}
ROWS = {
    SSH: ({**ROW, "trust": ".+"}, {"namespaces"}),
    NT: ({**ROW, "url": URL, "not_tried": "accept|stop"}, {"expected"}),
    **dict.fromkeys(SETS, ({**ROW, "trust": ".+", "tool": "[A-Za-z0-9][A-Za-z0-9._-]*"}, set())),
}


class Stopped(BaseException):
    """A signal asked the program to end; no handler of ordinary errors may keep it."""


class Interrupts:
    """Let a signal interrupt only a wait, so that it never splits a step from its cleanup."""

    def __init__(self):
        """Take over the signals that end a job."""
        self.pending = False
        self.waiting = False
        for name in ("SIGTERM", "SIGINT", "SIGHUP"):
            signal.signal(getattr(signal, name), self._received)
        signal.signal(signal.SIGALRM, self._late)

    def _received(self, *_):
        self.pending = True
        if self.waiting:
            self.waiting = False
            raise Stopped

    def _late(self, *_):
        if self.waiting:
            self.waiting = False
            raise TimeoutError

    def check(self):
        """Honour a signal that came between two waits."""
        if self.pending:
            raise Stopped

    @contextmanager
    def wait(self, limit=0):
        """Mark the blocking step inside as the place where a signal, or its time limit, may strike."""
        self.waiting = True
        try:
            signal.setitimer(signal.ITIMER_REAL, limit)
            self.check()
            yield
        finally:
            self.waiting = False
            signal.setitimer(signal.ITIMER_REAL, 0)


def _unknown(cause=UNAVAILABLE):
    return image.ProbeError(MISSING, cause)


class Refusal(NamedTuple):
    """A service said no: is its code on the list, and why the control read fails to confirm it."""

    listed: bool
    gap: str | None


class Signature(NamedTuple):
    """The key of a signature that the independent check found valid over our own bytes."""

    key: bytes
    trusted: list


def _word(found):
    """Give a row its outcome and cause. Here alone a right is called denied, by its proof."""
    if isinstance(found, Refusal):
        if found.gap:
            return MISSING, found.gap
        return (RED, night.DENIED) if found.listed else (MISSING, NO_CREDENTIAL)
    if isinstance(found, Signature):
        if found.key in found.trusted:
            return night.GREEN, "verified"
        return RED, night.DENIED
    words = {"uploaded": night.GREEN, "lesser-evidence": NOT_TRIED}
    return words.get(found, MISSING), found


class Folder(NamedTuple):
    """An open folder. Its handle is what we work on; its path is only for a tool."""

    path: Path
    fd: int


def _open_folder(path, parent=None):
    """Open a folder itself: a link in its place is an error."""
    return os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent)


@contextmanager
def private_folder(path):
    """Open a folder that nobody else can change."""
    fd = _open_folder(path)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.geteuid() or info.st_mode & 0o022:
            raise PermissionError
        yield fd
    finally:
        os.close(fd)


def _create(folder, name):
    return os.open(name, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600, dir_fd=folder)


def _write(folder, name, content):
    with os.fdopen(_create(folder, name), "wb") as stream:
        stream.write(content)


def _read(folder, name):
    """Read a small file of an open folder: no link, no device, nothing empty."""
    with os.fdopen(
        os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=folder), "rb"
    ) as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise ValueError
        content = stream.read(MAX_FILE + 1)
    if not 0 < len(content) <= MAX_FILE:
        raise ValueError
    return content


def _names(folder):
    with os.scandir(folder) as entries:
        return [entry.name for entry in entries]


def _empty(folder, keep, force):
    """Remove all but one entry of an open folder. With force, open what a dead tool locked."""
    for name in _names(folder):
        if name == keep:
            continue
        try:
            inner = _open_folder(name, folder)
        except OSError as error:
            if error.errno not in (errno.ENOTDIR, errno.ELOOP):
                raise
            os.unlink(name, dir_fd=folder)
            continue
        try:
            if force:
                os.fchmod(inner, 0o700)
            _empty(inner, None, force)
        finally:
            os.close(inner)
        os.rmdir(name, dir_fd=folder)


def _remove(parent, name, folder, force=False):
    """Take the mark of ownership last, so that a second interruption leaves the rest provable."""
    _empty(folder, OWNER, force)
    with suppress(FileNotFoundError):
        os.unlink(OWNER, dir_fd=folder)
    if not os.path.samestat(os.stat(name, dir_fd=parent, follow_symlinks=False), os.fstat(folder)):
        raise FileExistsError
    os.rmdir(name, dir_fd=parent)


def _mark(name, folder):
    """Name this very folder, so that a copy of its mark proves nothing for another one."""
    info = os.fstat(folder)
    return f"{name} {info.st_dev} {info.st_ino}".encode()


class Scratch:
    """One private folder, marked as ours and locked while this process or a tool of it lives."""

    def __init__(self, parent, path):
        """Lock the mark before it has content: a mark that can be read is a mark that was locked."""
        self.parent = parent
        self.name = PREFIX + secrets.token_hex(8)
        os.mkdir(self.name, 0o700, dir_fd=parent)
        self.folder = Folder(path / self.name, _open_folder(self.name, parent))
        try:
            self.owner = _create(self.folder.fd, OWNER)
            fcntl.flock(self.owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
            os.write(self.owner, _mark(self.name, self.folder.fd))
        except OSError:
            _remove(parent, self.name, self.folder.fd)
            raise

    def room(self, name):
        """Make the folder of one row."""
        os.mkdir(name, 0o700, dir_fd=self.folder.fd)
        return Folder(self.folder.path / name, _open_folder(name, self.folder.fd))

    def note_tool(self, group):
        """Keep on disk that a tool may live, and its process group as soon as that is known."""
        note = os.open(TOOL, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600, dir_fd=self.folder.fd)
        try:
            os.write(note, str(group).encode())
        finally:
            os.close(note)

    def tool_ended(self):
        """Forget the tool, once it is gone."""
        with suppress(FileNotFoundError):
            os.unlink(TOOL, dir_fd=self.folder.fd)

    def remove(self):
        """Say whether everything is gone. A refusal is reported, not worked around."""
        try:
            _remove(self.parent, self.name, self.folder.fd)
        except (OSError, RecursionError):
            return False
        finally:
            os.close(self.owner)
            os.close(self.folder.fd)
        return True


def _tool_may_live(folder):
    """Believe only the absence of a note, or of every process in the group that it names."""
    try:
        group = int(_read(folder, TOOL))
        if group > 1:
            os.killpg(group, 0)
    except FileNotFoundError:
        return False
    except ProcessLookupError:
        return False
    except (OSError, ValueError):
        return True
    return True


def _take_leftover(name, folder):
    """Return the locked mark of a dead run: our user, this very folder, no lock, no living tool."""
    if os.fstat(folder).st_uid != os.geteuid() or _read(folder, OWNER) != _mark(name, folder):
        raise ValueError
    owner = os.open(OWNER, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=folder)
    try:
        fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if _tool_may_live(folder):
            raise ValueError
    except BaseException:
        os.close(owner)
        raise
    return owner


def _leftover(parent, name):
    with suppress(OSError, ValueError):
        folder = _open_folder(name, parent)
        try:
            return _take_leftover(name, folder), folder
        except BaseException:
            os.close(folder)
            raise
    return None


def sweep(parent):
    """Remove what killed runs left, and nothing that is not provably theirs and over."""
    for name in _names(parent):
        if not name.startswith(PREFIX) or not (taken := _leftover(parent, name)):
            continue
        owner, folder = taken
        try:
            # Another run may have removed it between our look and our lock.
            with suppress(FileNotFoundError):
                _remove(parent, name, folder, force=True)
        finally:
            os.close(owner)
            os.close(folder)


@contextmanager
def private_file(folder, name, value):
    """Keep the key only inside this block: the open file is emptied even if its folder is locked."""
    with os.fdopen(_create(folder, name), "wb") as stream:
        try:
            stream.write(os.fsencode(value.rstrip("\r\n") + "\n"))
            stream.flush()
            yield
        finally:
            stream.truncate(0)


@contextmanager
def state_folder():
    """Open the folder that outlives every run."""
    path = Path.home()
    for part in Path(STATE).parts:
        path /= part
        path.mkdir(mode=0o700, exist_ok=True)
    with private_folder(path) as fd:
        yield fd


def settle(record, state):
    """Make a record outlive a crash, with every folder on the way to it, also one made earlier."""
    os.fsync(record)
    os.fsync(state)
    for path in (Path.home() / STATE).parents[: len(Path(STATE).parts)]:
        folder = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(folder)
        finally:
            os.close(folder)


def secret(name):
    """Read a named variable. Blank counts as absent, as it does in the release jobs."""
    value = os.environ.get(name, "")
    if not value.strip():
        raise _unknown(NO_INPUT)
    return value


def bearer(name):
    """Return a token that may travel. The caller knows the slot; a key put in it by mistake stays."""
    value = secret(name)
    try:
        decoded = base64.b64decode(value + "==")
    except ValueError:
        decoded = b""
    if re.search(b"PRIVATE KEY", value.encode() + decoded) or not re.fullmatch(
        r"[\x21-\x7e]+", value
    ):
        raise _unknown(NO_INPUT)
    return value


class Probes:
    """The tries of one run, sharing its plan, its clock, its scratch folder and its signals."""

    def __init__(self, plan, args, stop, scratch):
        """Keep the parts that every row needs."""
        self.plan = plan
        self.clock = args.clock
        # A fixed clock serves loopback trials only and must not disturb the mark of the real one.
        self.time_mark = "clock-fixed" if args.now else "clock"
        self.settled = False
        self.limit = args.tool_timeout
        self.stop = stop
        self.scratch = scratch

    def now(self):
        """Return the time, and whether it is behind the latest time that any run has seen."""
        with state_folder() as state:
            mark = os.open(
                self.time_mark, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600, dir_fd=state
            )
            try:
                with self.stop.wait(self.limit):
                    fcntl.flock(mark, fcntl.LOCK_EX)
                # Read under the lock: a run that waited here must not look late to itself.
                value = self.clock().astimezone(UTC)
                seen = os.read(mark, 64)
                if seen and value < _utc(seen.decode()):
                    return value, True
                # Always the same length, so that no crash leaves an older, longer or empty time.
                os.pwrite(mark, value.isoformat(timespec="microseconds").encode(), 0)
                # Once for a run: what the later looks add to it is the length of the run.
                if not self.settled:
                    settle(mark, state)
                    self.settled = True
            finally:
                os.close(mark)
        return value, False

    def ask(self, url, token, until, headers=None, body=None):
        """Send one request to one host, which no proxy or redirect changes, and end it in time."""
        left = until - time.monotonic()
        if left <= 0:
            return 0, b"", 0
        parts = urlsplit(url)
        if parts.scheme == HTTPS:
            conn = HTTPSConnection(
                parts.hostname, parts.port, timeout=8, context=image.tls_context()
            )
        else:
            conn = HTTPConnection(parts.hostname, parts.port, timeout=8)
        path = (parts.path or "/") + ("?" + parts.query if parts.query else "")
        sent = {
            "Authorization": "Bearer " + token,
            "User-Agent": "release-rights",
            "Accept": "application/json",
            **(headers or {}),
        }
        try:
            with self.stop.wait(left):
                conn.request("GET" if body is None else "POST", path, body=body, headers=sent)
                return _answer(conn)
        except (OSError, ValueError, HTTPException):
            return 0, b"", 0
        finally:
            conn.close()

    def refusal(self, row, url, token, until, answer):
        """Ask who we are at the host that said no, in the time left; None if it did not say no."""
        status, raw, _ = answer
        listed = _listed(row["probe"], raw)
        if status != HTTPStatus.UNAUTHORIZED and not (status == HTTPStatus.FORBIDDEN and listed):
            return None
        control = row.get(CONTROL)
        if not control:
            return Refusal(listed, NO_CONTROL)
        address = urlsplit(url)._replace(path=control["path"], query="").geturl()
        status, raw, _ = self.ask(address, token, until)
        if status == HTTPStatus.UNAUTHORIZED:
            return Refusal(listed, NO_CREDENTIAL)
        named = status == HTTPStatus.OK and _object(raw).get(control["field"])
        return Refusal(listed, None if named == control["expected"] else NO_CONTROL)

    def claim(self, name):
        """Record on disk, before it is sent, that this upload may have been sent. Only one call can."""
        with state_folder() as state:
            try:
                record = _create(state, name)
            except FileExistsError:
                raise _unknown(ALREADY) from None
            try:
                settle(record, state)
            finally:
                os.close(record)

    def upload(self, row):
        """Make the one fixed upload. No call repeats it: nothing here can read whether it arrived."""
        name, url = row["target"], self.plan["artifact_url"]
        token = bearer(RUNTIME_TOKEN)
        self.claim(name)
        until = time.monotonic() + self.limit
        reply = self.ask(
            url,
            token,
            until,
            {
                "Content-Type": "application/octet-stream",
                "X-Artifact-Name": name,
                "X-Retention-Days": "1",
            },
            FIXTURE,
        )
        if refusal := self.refusal(row, url, token, until, reply):
            return refusal
        status, raw, _ = reply
        answer = _object(raw)
        number = answer.get("id")
        if (
            status != HTTPStatus.CREATED
            or type(number) is not int
            or number <= 0
            or answer.get("name") != name
        ):
            raise _unknown()
        return "uploaded"

    def nt(self, row, notes):
        """Read the lesser evidence. Its best result is "not tried"."""
        if row["credential"] not in TOKENS:
            raise _unknown(NO_ADAPTER)
        token = bearer(row["credential"])
        self.now()
        attempts = notes["attempts"] = []
        for attempt in range(2):
            until = time.monotonic() + self.limit
            status, raw, pause = reply = self.ask(row["url"], token, until)
            if status == HTTPStatus.OK:
                attempts.append("answered")
                break
            if refusal := self.refusal(row, row["url"], token, until, reply):
                attempts.append("refused")
                return refusal
            attempts.append(UNAVAILABLE)
            if attempt == 0:
                with self.stop.wait():
                    time.sleep(pause)
        else:
            raise _unknown()
        notes["evidence"] = self.evidence(row, _object(raw))
        return "lesser-evidence"

    def evidence(self, row, proof):
        """Accept a proof of this line and these settings, read in the last day, fact by fact."""
        if any(proof.get(key) != self.plan[key] for key in ("line", "settings_digest")):
            raise _unknown(NO_EVIDENCE)
        try:
            read = _utc(proof["time"])
        except (KeyError, TypeError, ValueError, OverflowError):
            raise _unknown(NO_EVIDENCE) from None
        now, set_back = self.now()
        if set_back:
            raise _unknown(SET_BACK)
        age = now - read
        if age < timedelta(0):
            raise _unknown(NO_EVIDENCE)
        if age > MAX_AGE:
            raise _unknown("stale-evidence")
        facts = proof.get("facts")
        if not isinstance(facts, dict):
            raise _unknown(NO_EVIDENCE)
        expected = row["expected"]
        # In Python 1 == True; a fact of another type says neither yes nor no.
        found = {
            name: facts[name]
            for name in expected
            if name in facts and type(facts[name]) is type(expected[name])
        }
        # It stops the release, but it may be another tag or draft just as well as a missing grant.
        if any(value != expected[name] for name, value in found.items()):
            raise _unknown(DIFFERS)
        if len(found) != len(expected):
            raise _unknown(NO_EVIDENCE)
        return {"time": read.isoformat(), "checks": sorted(found)}

    def tool(self, argv, folder, env):
        """Run one tool without its output, end its whole group whatever happens, return its code."""
        scratch = self.scratch
        scratch.note_tool("starting")
        try:
            process = subprocess.Popen(
                argv,
                cwd=folder.path,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
                # The tool holds the lock of our folder too, for as long as it lives.
                pass_fds=[scratch.owner],
            )
        except OSError:
            scratch.tool_ended()
            raise _unknown(TOOL_FAILED) from None
        try:
            scratch.note_tool(process.pid)
            with self.stop.wait():
                code = process.wait(timeout=self.limit)
        except subprocess.TimeoutExpired:
            raise _unknown(TOOL_FAILED) from None
        finally:
            with suppress(OSError):
                os.killpg(process.pid, signal.SIGKILL)
            process.wait()
            scratch.tool_ended()
        if code < 0:
            raise _unknown(TOOL_FAILED)
        return code

    def sign(self, argv, folder, env, signature):
        """Let a tool sign. Its failure is no denial; its success is a file that proves nothing yet."""
        if self.tool(argv, folder, env):
            raise _unknown(TOOL_FAILED)
        try:
            return _read(folder.fd, signature)
        except (OSError, ValueError):
            raise _unknown() from None

    def ssh(self, row, folder):
        """Sign in each production namespace, then judge each signature without the signer."""
        value = secret(row["credential"])
        trusted = _trusted_keys(Path(row["trust"]))
        program = _program("ssh-keygen")
        if not VERIFIER.is_file() or VERIFIER.samefile(program):
            raise _unknown()
        env = {**_child_environment(folder), "SSH_ASKPASS_REQUIRE": "never"}
        fixture = _fresh_fixture()
        with private_file(folder.fd, "key", value):
            for number, namespace in enumerate(row["namespaces"]):
                name = f"payload-{number}"
                _write(folder.fd, name, fixture)
                argv = [program, "-q", "-Y", "sign", "-f", folder.path / "key", "-n", namespace]
                argv.append(folder.path / name)
                signature = self.sign(argv, folder, env, name + ".sig")
                found = Signature(self.signed_by(signature, namespace, fixture), trusted)
                if found.key not in trusted:
                    break
        return found

    def signed_by(self, armored, namespace, fixture):
        """Return the public key that signed our own bytes for this use; anything else is no answer."""
        try:
            key, signature, signed = _ssh_signature(armored, namespace, fixture)
        except ValueError:
            raise _unknown() from None
        folder = self.scratch.room("verify-" + secrets.token_hex(8))
        try:
            pem = base64.encodebytes(ED25519_HEADER + key)
            pem = b"-----BEGIN PUBLIC KEY-----\n" + pem + b"-----END PUBLIC KEY-----\n"
            for name, content in (("public", pem), ("signature", signature), ("signed", signed)):
                _write(folder.fd, name, content)
            argv = [VERIFIER, "pkeyutl", "-verify", "-pubin", "-rawin"]
            for option, name in (
                ("-inkey", "public"),
                ("-in", "signed"),
                ("-sigfile", "signature"),
            ):
                argv += [option, folder.path / name]
            if self.tool(argv, folder, _child_environment(folder)):
                raise _unknown()
        finally:
            os.close(folder.fd)
        return key

    def signer(self, row, folder):
        """Use the whole credential set of a platform. Whatever its tool says, it proves nothing."""
        probe = row["probe"]
        key_name, password_name, public = SETS[probe]
        given = {
            "RIGHTS_PROBE": probe,
            "RIGHTS_KEY": secret(key_name),
            "RIGHTS_PASSWORD": secret(password_name),
        }
        if public:
            given[public[1]] = secret(public[0])
        if probe != JETBRAINS:
            given["RIGHTS_ARCHIVE"] = "pkcs12"
        if not Path(row["trust"]).is_file():
            raise _unknown(NO_INPUT)
        if row["credential"] == password_name and not _locked(probe, given["RIGHTS_KEY"]):
            raise _unknown(NO_EVIDENCE)
        if sys.platform == LINUX:
            raise _unknown(NATIVE_CHECK)
        env = {**_child_environment(folder), **given}
        _write(folder.fd, "payload", _payload(probe, _fresh_fixture()))
        argv = [_program(row["tool"]), "sign", folder.path / "payload", folder.path / "signature"]
        self.sign(argv, folder, env, "signature")
        # No verifier of ours reads this platform's own format, and the signer's word is no proof.
        raise _unknown(NATIVE_CHECK)

    def judge(self, number, row):
        """Turn one row into its public record. No diagnostic of a tool or service survives."""
        notes = {}
        try:
            if row["probe"] == ARTIFACT:
                found = self.upload(row)
            elif row["probe"] == NT:
                found = self.nt(row, notes)
            else:
                folder = self.scratch.room(f"row-{number}")
                try:
                    run = self.ssh if row["probe"] == SSH else self.signer
                    found = run(row, folder)
                finally:
                    os.close(folder.fd)
        except image.ProbeError as answer:
            found = answer.cause
        except Exception:  # noqa: BLE001 - never disclose a private diagnostic
            found = UNAVAILABLE
        return _record(row, *_word(found), **notes)

    def run(self):
        """Judge every row by itself, but sign nothing after a failed upload."""
        records = []
        if self.plan.get("artifact_url"):
            row = {
                "id": ARTIFACT,
                "probe": ARTIFACT,
                "target": f"rights-try-{self.plan['run']}-{self.plan['attempt']}",
                "credential": RUNTIME_TOKEN,
                "environment": "job",
                CONTROL: self.plan.get(CONTROL),
            }
            records.append(self.judge(0, row))
            if records[0]["outcome"] != night.GREEN:
                rest = [_record(row, MISSING, UNAVAILABLE) for row in self.plan["rows"]]
                return records + rest
        for number, row in enumerate(self.plan["rows"], 1):
            self.stop.check()
            records.append(self.judge(number, row))
        return records


def _record(row, outcome, cause, **notes):
    public = {key: row[key] for key in ("id", "target", "credential", "environment")}
    return {**public, "outcome": outcome, "cause": cause, **notes}


def _answer(conn):
    with conn.getresponse() as response:
        raw = response.read(image.MAX_BYTES + 1)
        if len(raw) > image.MAX_BYTES:
            return 0, b"", 0
        return response.status, raw, image._delay(response.getheader("Retry-After", "0"))


def _object(raw):
    try:
        answer = json.loads(raw, object_pairs_hook=night.unique_fields)
    except (ValueError, RecursionError):
        answer = None
    return answer if isinstance(answer, dict) else {}


def _listed(probe, raw):
    """Say whether an answer names a code, in a list of errors or by itself, and only listed ones."""
    answer = _object(raw)
    try:
        codes = {error["code"] for error in answer.get("errors", [answer])}
    except (TypeError, KeyError):
        return False
    return bool(codes) and codes <= DENIALS[probe]


def _utc(text):
    stamp = datetime.fromisoformat(text)
    if stamp.tzinfo is None:
        raise ValueError
    return stamp.astimezone(UTC)


def _trusted_keys(path):
    """Read bare OpenSSH public keys; options or names before the key are refused."""
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except (OSError, ValueError):
        raise _unknown(NO_INPUT) from None
    keys = [line.split()[:2] for line in lines if line.strip() and not line.startswith("#")]
    try:
        # The release keys are of this one kind; another kind needs a verifier of its own.
        if not keys or any(kind != ED25519 for kind, _ in keys):
            raise ValueError
        return [_ed25519(base64.b64decode(key, validate=True), 32) for _, key in keys]
    except ValueError:
        raise _unknown(NO_INPUT) from None


def _strings(raw, count):
    """Split exactly this many length-prefixed fields."""
    fields = []
    for _ in range(count):
        start = struct.calcsize(">I")
        end = start + int.from_bytes(raw[:start], "big")
        if not start <= end <= len(raw):
            raise ValueError
        fields.append(raw[start:end])
        raw = raw[end:]
    if raw:
        raise ValueError
    return fields


def _ed25519(raw, size):
    kind, value = _strings(raw, 2)
    if kind != ED25519.encode() or len(value) != size:
        raise ValueError
    return value


def _ssh_signature(armored, namespace, message):
    """Read an SSH signature: its key, its raw signature, and the bytes that it has to cover."""
    found = re.fullmatch(
        rb"-----BEGIN SSH SIGNATURE-----\n([A-Za-z0-9+/=\n]+)\n-----END SSH SIGNATURE-----\n*",
        armored,
    )
    start = b"SSHSIG" + (1).to_bytes(4, "big")
    raw = base64.b64decode(found[1].replace(b"\n", b""), validate=True) if found else b""
    if not raw.startswith(start):
        raise ValueError
    key, use, reserved, digest, signature = _strings(raw[len(start) :], 5)
    if use != namespace.encode() or reserved or digest not in (b"sha256", b"sha512"):
        raise ValueError
    fields = (use, reserved, digest, hashlib.new(digest.decode(), message).digest())
    signed = b"SSHSIG" + b"".join(len(field).to_bytes(4, "big") + field for field in fields)
    return _ed25519(key, 32), _ed25519(signature, 64), signed


def _program(name):
    found = shutil.which(name)
    if not found:
        raise _unknown()
    return Path(found).absolute()


def _fresh_fixture():
    """Make bytes that no earlier signature can cover."""
    return FIXTURE + secrets.token_hex(32).encode() + b"\n"


def _child_environment(folder):
    """Give a tool nothing it was not handed, and no home of ours to write into."""
    env = {name: os.environ[name] for name in CHILD_ENVIRONMENT if name in os.environ}
    return {**env, **dict.fromkeys(("HOME", "TMPDIR", "TMP", "TEMP"), str(folder.path))}


def _locked(probe, key):
    """Say whether the password was needed at all: a plain key opens with any password."""
    return probe != JETBRAINS or bool(re.search("ENCRYPTED", key))


def _payload(probe, fixture):
    """Make the inert file of the kind a platform signs: a zip, a Windows program, or plain bytes."""
    if probe == JETBRAINS:
        packed = io.BytesIO()
        with zipfile.ZipFile(packed, "w") as archive:
            archive.writestr("fixture.txt", fixture)
        return packed.getvalue()
    if probe != WINDOWS:
        return fixture
    dos = b"MZ".ljust(60, b"\0") + struct.pack("<I", 64)
    header = b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 1, 0, 0, 0, 240, 0x22)
    sizes = struct.pack("<HBBIIIII", 0x20B, 14, 0, 0x200, 0, 0, 0x1000, 0x1000)
    image_fields = (0x140000000, 0x1000, 0x200, 6, 0, 0, 0, 6, 0, 0, 0x2000, 0x200, 0, 3, 0)
    layout = struct.pack("<QIIHHHHHHIIIIHH", *image_fields)
    memory = struct.pack("<QQQQII", 0x100000, 0x1000, 0x100000, 0x1000, 0, 16) + bytes(128)
    section = struct.pack("<8sIIIIIIHHI", b".text", 1, 0x1000, 0x200, 0x200, 0, 0, 0, 0, 0x60000020)
    return (dos + header + sizes + layout + memory + section).ljust(0x200, b"\0") + (
        b"\xc3" + fixture
    ).ljust(0x200, b"\0")


def _require(data, patterns, others):
    """Accept exactly these fields, each text one matching its whole pattern."""
    if (
        not isinstance(data, dict)
        or set(data) != set(patterns) | others
        or not all(
            isinstance(data[name], str) and re.fullmatch(pattern, data[name])
            for name, pattern in patterns.items()
        )
    ):
        raise ValueError


def _local(url):
    """Accept HTTPS, or plain HTTP to a loopback address; say whether it stays on this machine."""
    parts = urlsplit(url)
    try:
        loopback = ipaddress.ip_address(parts.hostname or "").is_loopback
    except ValueError:
        loopback = False
    if (
        not re.fullmatch(URL, url)
        or not parts.hostname
        or parts.port == 0
        or not (parts.scheme == HTTPS or (parts.scheme == HTTP and loopback))
    ):
        raise ValueError
    return loopback


def _place(path):
    """Name an address in one way, however it is spelled."""
    return posixpath.normpath("/" + unquote(path).lstrip("/")).casefold()


def _check_control(control, url):
    """Refuse a control that is not understood, or that only asks the judged address again."""
    _require(control, CONTROLS, set())
    if _place(control["path"]) == _place(urlsplit(url).path):
        raise ValueError


def _check_row(row):
    patterns, others = ROWS[row["probe"]]
    optional = {CONTROL} & set(row) if row["probe"] == NT else set()
    _require(row, patterns, others | {"probe"} | optional)
    probe, credential = row["probe"], row["credential"]
    if optional:
        _check_control(row[CONTROL], row["url"])
    if probe == NT:
        facts = row["expected"]
        if (
            credential in SIGNING
            or not isinstance(facts, dict)
            or not facts
            or not all(re.fullmatch("[a-z][a-z0-9_]*", name) for name in facts)
            or not all(type(value) in (bool, int, str) for value in facts.values())
        ):
            raise ValueError
    elif probe == SSH:
        names = row["namespaces"]
        if (
            not isinstance(names, list)
            or not names
            or credential != RELEASE_KEY
            or not all(isinstance(name, str) and re.fullmatch(SLUG, name) for name in names)
            or len(set(names)) != len(names)
        ):
            raise ValueError
    else:
        key, password, public = SETS[probe]
        if credential not in {key, password, public and public[0]}:
            raise ValueError


def load_plan(path, fixed_clock):
    """Refuse the whole plan before any key is read if one part of it is not understood."""
    plan = json.loads(path.read_bytes(), object_pairs_hook=night.unique_fields)
    upload = {"artifact_url"} & set(plan)
    optional = {CONTROL} & set(plan) if upload else set()
    _require(plan, PLAN, {"rows"} | upload | optional)
    if optional:
        _check_control(plan[CONTROL], plan["artifact_url"])
    rows = plan["rows"]
    if not isinstance(rows, list) or not rows:
        raise ValueError
    for row in rows:
        _check_row(row)
    ids = [row["id"] for row in rows]
    if len({*ids, ARTIFACT}) != len(ids) + 1:
        raise ValueError
    urls = [row["url"] for row in rows if row["probe"] == NT]
    local = [_local(url) for url in urls + [plan[name] for name in upload]]
    # A given time could make old evidence of a real service look fresh.
    if fixed_clock and not all(local):
        raise ValueError
    return plan


def exit_code(plan, records, clean):
    """Let a denial decide before a gap, and a gap before the policy."""
    outcomes = {record["outcome"] for record in records}
    policy = {row["id"]: row.get("not_tried") for row in plan["rows"]}
    if not clean:
        return 2
    if RED in outcomes:
        return 1
    if MISSING in outcomes:
        return 2
    return int(any(r["outcome"] == NOT_TRIED and policy[r["id"]] != ACCEPT for r in records))


def publish(path, record):
    """Write a whole receipt under a name that is still free; the receipt of another call stays."""
    with tempfile.NamedTemporaryFile("w", dir=path.parent, encoding="utf-8") as stream:
        json.dump(record, stream, sort_keys=True)
        stream.flush()
        os.link(stream.name, path)


def try_rows(plan, args, stop):
    """Judge the rows in a scratch folder of our own; say whether that folder is gone again."""
    path = args.scratch.resolve(strict=True)
    with private_folder(path) as parent:
        sweep(parent)
        scratch = Scratch(parent, path)
        clean = False
        try:
            records = Probes(plan, args, stop, scratch).run()
        finally:
            clean = scratch.remove()
            if not clean:
                sys.stderr.write("scratch folder not removed\n")
    return records, clean


def run(args, stop):
    """Prove that the receipt can be written before anything is sent, signed or uploaded."""
    if os.path.lexists(args.receipt):
        raise FileExistsError
    plan = load_plan(args.plan, args.now is not None)
    with tempfile.NamedTemporaryFile(dir=args.receipt.parent):
        observed = args.clock().isoformat()
    records, clean = try_rows(plan, args, stop)
    stop.check()
    if not clean:
        records = [
            r if r["outcome"] == RED else _record(r, MISSING, "cleanup-failed") for r in records
        ]
    publish(args.receipt, {**{key: plan[key] for key in PLAN}, "time": observed, "rows": records})
    for record in records:
        sys.stdout.write(
            f"{record['id']} {record['outcome']} ({record['cause']}){HINTS.get(record['cause'], '')}\n"
        )
    return exit_code(plan, records, clean)


def main(argv=None):
    """Write one receipt for one plan, or none when no honest one is possible."""
    parser = image._Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--plan", type=Path, required=True, help="rows to judge, without secrets")
    parser.add_argument(
        "--receipt", type=Path, required=True, help="new file for this run's result"
    )
    parser.add_argument(
        "--scratch", type=Path, required=True, help="existing folder only we can change"
    )
    parser.add_argument("--now", type=_utc, help="fixed UTC time, only for a loopback service")
    parser.add_argument(
        "--tool-timeout",
        type=int,
        default=60,
        choices=range(1, MAX_TOOL_SECONDS + 1),
        metavar="SECONDS",
        help="longest time one tool, or one whole answer of a service, may take (default 60)",
    )
    args = parser.parse_args(argv)
    if not fcntl:
        sys.stderr.write("this system has no folder locks; nothing was tried\n")
        return 2
    args.clock = (lambda: args.now) if args.now else (lambda: datetime.now(UTC))
    try:
        stop = Interrupts()
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        return run(args, stop)
    except Stopped:
        sys.stderr.write("stopped\n")
    except FileExistsError:
        sys.stderr.write("the receipt exists already, or a folder was exchanged\n")
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        sys.stderr.write("invalid input, or scratch or receipt unavailable\n")
    return 2


if __name__ == "__main__":
    sys.exit(main())
