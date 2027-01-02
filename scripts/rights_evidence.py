"""Try signing keys on a made-up file; read lesser evidence for rights that cannot be tried.

Exit 0: every row is green, or is fresh "not tried" evidence its policy accepts. Exit 1: a right was
denied, or the policy stops on "not tried". Exit 2: no trustworthy answer, and no receipt when the
program itself was stopped or refused its input.
"""

import base64
import io
import ipaddress
import json
import os
import re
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
from urllib.parse import urlsplit

import rights_image as image
import rights_night as night

try:
    import fcntl
    import resource
except ImportError:  # Windows: no lock that a dead run gives back, so no leftover is provably ours
    fcntl = resource = None

FIXTURE = b"release-rights fixture\n"
MAX_AGE = timedelta(hours=24)
MAX_TOOL_SECONDS = 600
PREFIX = "rights-evidence-"
OWNER = "owner"
IDENTITY = "release-rights"
RUNTIME_TOKEN = "ACTIONS_RUNTIME_TOKEN"
NOT_TRIED = "not-tried"
MISSING = "missing"
UNAVAILABLE = "unavailable"
NO_EVIDENCE = "missing-evidence"
NO_INPUT = "missing-input"
RED = "red"
ACCEPT = "accept"
ARTIFACT = "artifact"
NT, SSH, JETBRAINS, WINDOWS = "nt", "ssh", "jetbrains", "windows"
HTTP, HTTPS = "http", "https"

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
SIGNING = {"RELEASE_SIGNING_KEY", *(name for entry in SETS.values() for name in entry[:2])}
# A child sees no variable whose name has one of these words, apart from what its probe hands over.
SECRET_WORDS = re.compile(
    "(^|_)(CREDENTIALS?|KEY|P12|P8|PASSPHRASE|PASSWORD|PAT|PFX|SECRET|TOKEN)(_|$)", re.IGNORECASE
)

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
            if hasattr(signal, name):
                signal.signal(getattr(signal, name), self._received)

    def _received(self, *_):
        self.pending = True
        if self.waiting:
            self.waiting = False
            raise Stopped

    def check(self):
        """Honour a signal that came between two waits."""
        if self.pending:
            raise Stopped

    @contextmanager
    def wait(self):
        """Mark the one blocking call inside as the place where a signal may strike."""
        self.waiting = True
        try:
            self.check()
            yield
        finally:
            self.waiting = False


def _unknown(cause=UNAVAILABLE):
    return image.ProbeError(MISSING, cause)


def _remove(folder):
    """Take the mark of ownership last, so that a second interruption leaves the rest provable."""
    for entry in folder.iterdir():
        if entry.name != OWNER:
            if entry.is_dir() and not entry.is_symlink():
                shutil.rmtree(entry)
            else:
                entry.unlink()
    (folder / OWNER).unlink(missing_ok=True)
    folder.rmdir()


class Scratch:
    """One private folder, marked as ours and locked for as long as this process lives."""

    def __init__(self, parent):
        """Lock the mark before it has content: a mark that can be read is a mark that was locked."""
        self.folder = Path(tempfile.mkdtemp(prefix=PREFIX, dir=parent))
        try:
            self.owner = (self.folder / OWNER).open("x", encoding="utf-8")
            if fcntl:
                fcntl.flock(self.owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
            self.owner.write(self.folder.name)
            self.owner.flush()
        except BaseException:
            shutil.rmtree(self.folder, ignore_errors=True)
            raise

    def remove(self):
        """Say whether everything is gone. A refusal is reported, not worked around."""
        if not fcntl:
            self.owner.close()
        try:
            _remove(self.folder)
        except OSError:
            return False
        finally:
            self.owner.close()
        return True


def _make_removable(folder):
    for root, folders, _ in os.walk(folder):
        for name in folders:
            path = Path(root, name)
            if not path.is_symlink():
                path.chmod(0o700)


def sweep(parent):
    """Remove what a killed run left: our mark with the folder's own name, our user, no live lock."""
    if not fcntl:
        return
    for folder in parent.glob(PREFIX + "*"):
        try:
            info = folder.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.geteuid():
                continue
            fd = os.open(folder / OWNER, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except OSError:
            continue
        with os.fdopen(fd, "rb") as owner:
            if owner.read(len(folder.name) + 1) != os.fsencode(folder.name):
                continue
            try:
                fcntl.flock(owner, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except OSError:
                continue
            if folder.exists():
                _make_removable(folder)
                _remove(folder)


@contextmanager
def private_file(path, value):
    """Keep the key only inside this block: the open file is emptied even if its folder is locked."""
    fd = os.open(path, os.O_RDWR | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as stream:
        try:
            stream.write(os.fsencode(value.rstrip("\r\n") + "\n"))
            stream.flush()
            yield
        finally:
            stream.truncate(0)


def secret(name):
    """Read a named variable. Blank counts as absent, as it does in the release jobs."""
    value = os.environ.get(name, "")
    if not value.strip():
        raise _unknown(NO_INPUT)
    return value


def bearer(name):
    """Return a token that may travel. A private key signs here and is never sent to a service."""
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

    def __init__(self, plan, args, stop, folder):
        """Keep the parts that every row needs."""
        self.plan = plan
        self.clock = args.clock
        self.limit = args.tool_timeout
        self.stop = stop
        self.folder = folder

    def ask(self, url, token, headers=None, body=None):
        """Send one request to one host. Neither a proxy nor a redirect can lead it elsewhere."""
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
            with self.stop.wait():
                conn.request("GET" if body is None else "POST", path, body=body, headers=sent)
                return _answer(conn)
        except (OSError, ValueError, HTTPException):
            return 0, b"", 0
        finally:
            conn.close()

    def upload(self, name):
        """Make the one fixed upload. It is never repeated: an unclear end may have stored it."""
        status, raw, _ = self.ask(
            self.plan["artifact_url"],
            bearer(RUNTIME_TOKEN),
            {
                "Content-Type": "application/octet-stream",
                "X-Artifact-Name": name,
                "X-Retention-Days": "1",
            },
            FIXTURE,
        )
        if _refused(status, raw):
            raise image.ProbeError(RED, night.DENIED)
        answer = _object(raw)
        number = answer.get("id")
        if (
            status != HTTPStatus.CREATED
            or type(number) is not int
            or number <= 0
            or answer.get("name") != name
        ):
            raise _unknown()
        return night.GREEN, "uploaded"

    def nt(self, row, notes):
        """Read the lesser evidence. Its best result is "not tried"."""
        token = bearer(row["credential"])
        attempts = notes["attempts"] = []
        for attempt in range(2):
            status, raw, pause = self.ask(row["url"], token)
            if status == HTTPStatus.OK:
                attempts.append("answered")
                break
            if _refused(status, raw):
                attempts.append(night.DENIED)
                raise image.ProbeError(RED, night.DENIED)
            attempts.append(UNAVAILABLE)
            if attempt == 0:
                with self.stop.wait():
                    time.sleep(pause)
        else:
            raise _unknown()
        notes["evidence"] = self.evidence(row, _object(raw))
        return NOT_TRIED, "lesser-evidence"

    def evidence(self, row, proof):
        """Accept a proof of this line and these settings, read in the last day, fact by fact."""
        if any(proof.get(key) != self.plan[key] for key in ("line", "settings_digest")):
            raise _unknown(NO_EVIDENCE)
        try:
            read = _utc(proof["time"])
        except (KeyError, TypeError, ValueError, OverflowError):
            raise _unknown(NO_EVIDENCE) from None
        age = self.clock() - read
        if age < timedelta(0):
            raise _unknown(NO_EVIDENCE)
        if age > MAX_AGE:
            raise _unknown("stale-evidence")
        facts = proof.get("facts")
        if not isinstance(facts, dict):
            raise _unknown(NO_EVIDENCE)
        expected = row["expected"]
        found = {name: facts[name] for name in expected if facts.get(name) is not None}
        # In Python 1 == True; a number is no permission.
        if any(
            type(value) is not type(expected[name]) or value != expected[name]
            for name, value in found.items()
        ):
            raise image.ProbeError(RED, night.DENIED)
        if len(found) != len(expected):
            raise _unknown(NO_EVIDENCE)
        return {"time": read.isoformat(), "checks": sorted(found)}

    def tool(self, argv, folder, env, payload=None):
        """Run one tool without its output and end its whole group, whatever happens."""
        with (payload or Path(os.devnull)).open("rb") as source:
            try:
                process = subprocess.Popen(
                    argv,
                    cwd=folder,
                    env=env,
                    stdin=source,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            except OSError:
                raise _unknown() from None
        try:
            with self.stop.wait():
                code = process.wait(timeout=self.limit)
        except subprocess.TimeoutExpired:
            raise _unknown() from None
        finally:
            with suppress(OSError):
                if hasattr(os, "killpg"):
                    os.killpg(process.pid, signal.SIGKILL)
                else:
                    process.kill()
            process.wait()
        if code < 0:
            raise _unknown()
        if code:
            raise image.ProbeError(RED, night.DENIED)

    def ssh(self, row, folder):
        """Sign in each production namespace, then verify against the independent public keys."""
        value = secret(row["credential"])
        keys = _trusted_keys(Path(row["trust"]))
        program = _program("ssh-keygen")
        env = {**_child_environment(folder), "SSH_ASKPASS_REQUIRE": "never"}
        key, trusted = folder / "key", folder / "trusted"
        with private_file(key, value):
            for number, namespace in enumerate(row["namespaces"]):
                payload = folder / f"payload-{number}"
                payload.write_bytes(FIXTURE)
                trusted.write_text(
                    "".join(f'{IDENTITY} namespaces="{namespace}" {line}\n' for line in keys),
                    encoding="utf-8",
                )
                scope = ["-n", namespace]
                self.tool([program, "-q", "-Y", "sign", "-f", key, *scope, payload], folder, env)
                signature = _signature(payload.with_name(payload.name + ".sig"))
                verify = [program, "-q", "-Y", "verify", "-f", trusted, "-I", IDENTITY, *scope]
                self.tool([*verify, "-s", signature], folder, env, payload)
        return night.GREEN, "verified"

    def signer(self, row, folder):
        """Use the whole credential set of a platform, the one under test among them."""
        probe = row["probe"]
        key_name, password_name, public = SETS[probe]
        trust = Path(row["trust"]).absolute()
        given = {
            "RIGHTS_PROBE": probe,
            "RIGHTS_TRUST": str(trust),
            "RIGHTS_KEY": secret(key_name),
            "RIGHTS_PASSWORD": secret(password_name),
        }
        if public:
            given[public[1]] = secret(public[0])
        if probe != JETBRAINS:
            given["RIGHTS_ARCHIVE"] = "pkcs12"
        if not trust.is_file():
            raise _unknown(NO_INPUT)
        program = _program(row["tool"])
        env = {**_child_environment(folder), **given}
        payload, signature = folder / "payload", folder / "signature"
        payload.write_bytes(_payload(probe))
        self.tool([program, "sign", payload, signature], folder, env)
        self.tool([program, "verify", payload, _signature(signature)], folder, env)
        if row["credential"] == password_name and not _locked(probe, given["RIGHTS_KEY"]):
            raise _unknown(NO_EVIDENCE)
        return night.GREEN, "verified"

    def judge(self, number, row):
        """Turn one row into its public record. No diagnostic of a tool or service survives."""
        notes = {}
        try:
            if row["probe"] == ARTIFACT:
                outcome, cause = self.upload(row["target"])
            elif row["probe"] == NT:
                outcome, cause = self.nt(row, notes)
            else:
                folder = self.folder / f"row-{number}"
                folder.mkdir(mode=0o700)
                run = self.ssh if row["probe"] == SSH else self.signer
                outcome, cause = run(row, folder)
        except image.ProbeError as answer:
            outcome, cause = answer.outcome, answer.cause
        except Exception:  # noqa: BLE001 - never disclose a private diagnostic
            outcome, cause = MISSING, UNAVAILABLE
        return _record(row, outcome, cause, **notes)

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


def _refused(status, raw):
    """Know the refusal codes of the image probe, in a list of errors or as the answer itself."""
    return image._denied(status, raw) or image._denied(
        status, json.dumps({"errors": [_object(raw)]})
    )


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
    keys = [
        " ".join(line.split()[:2]) for line in lines if line.strip() and not line.startswith("#")
    ]
    if not keys or not all(re.fullmatch(r"(ssh|ecdsa|sk)-\S+ [A-Za-z0-9+/=]+", k) for k in keys):
        raise _unknown(NO_INPUT)
    return keys


def _program(name):
    found = shutil.which(name)
    if not found:
        raise _unknown()
    return Path(found).absolute()


def _signature(path):
    if path.is_symlink() or not path.is_file() or not path.stat().st_size:
        raise _unknown()
    return path


def _child_environment(folder):
    """Give a tool no secret it was not handed, no agent, and no home of ours to write into."""
    env = {
        name: value
        for name, value in os.environ.items()
        if not SECRET_WORDS.search(name)
        and not name.startswith("RIGHTS_")
        and name not in {"SSH_AUTH_SOCK", "SSH_ASKPASS"}
    }
    return {**env, **dict.fromkeys(("HOME", "TMPDIR", "TMP", "TEMP"), str(folder))}


def _locked(probe, key):
    """Say whether the password was needed at all: a plain key opens with any password."""
    return probe != JETBRAINS or bool(re.search("ENCRYPTED", key))


def _payload(probe):
    """Make the inert file of the kind a platform signs: a zip, a Windows program, or plain bytes."""
    if probe == JETBRAINS:
        packed = io.BytesIO()
        with zipfile.ZipFile(packed, "w") as archive:
            archive.writestr("fixture.txt", FIXTURE)
        return packed.getvalue()
    if probe != WINDOWS:
        return FIXTURE
    dos = b"MZ".ljust(60, b"\0") + struct.pack("<I", 64)
    header = b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 1, 0, 0, 0, 240, 0x22)
    sizes = struct.pack("<HBBIIIII", 0x20B, 14, 0, 0x200, 0, 0, 0x1000, 0x1000)
    image_fields = (0x140000000, 0x1000, 0x200, 6, 0, 0, 0, 6, 0, 0, 0x2000, 0x200, 0, 3, 0)
    layout = struct.pack("<QIIHHHHHHIIIIHH", *image_fields)
    memory = struct.pack("<QQQQII", 0x100000, 0x1000, 0x100000, 0x1000, 0, 16) + bytes(128)
    section = struct.pack("<8sIIIIIIHHI", b".text", 1, 0x1000, 0x200, 0x200, 0, 0, 0, 0, 0x60000020)
    return (dos + header + sizes + layout + memory + section).ljust(0x200, b"\0") + b"\xc3".ljust(
        0x200, b"\0"
    )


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


def _check_row(row):
    patterns, others = ROWS[row["probe"]]
    _require(row, patterns, others | {"probe"})
    probe, credential = row["probe"], row["credential"]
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
    _require(plan, PLAN, {"rows"} | upload)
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


def run(args, stop):
    """Prove that the receipt can be written before anything is sent, signed or uploaded."""
    if args.receipt.exists() and args.receipt.samefile(args.plan):
        raise ValueError
    args.receipt.unlink(missing_ok=True)
    plan = load_plan(args.plan, args.now is not None)
    with tempfile.NamedTemporaryFile(dir=args.receipt.parent):
        observed = args.clock().isoformat()
    parent = args.scratch.resolve(strict=True)
    sweep(parent)
    scratch = Scratch(parent)
    clean = False
    try:
        records = Probes(plan, args, stop, scratch.folder).run()
    finally:
        clean = scratch.remove()
        if not clean:
            sys.stderr.write("scratch folder not removed\n")
    stop.check()
    if not clean:
        records = [
            r if r["outcome"] == RED else _record(r, MISSING, "cleanup-failed") for r in records
        ]
    image._save(
        args.receipt, {**{key: plan[key] for key in PLAN}, "time": observed, "rows": records}
    )
    for record in records:
        sys.stdout.write(f"{record['id']} {record['outcome']} ({record['cause']})\n")
    return exit_code(plan, records, clean)


def main(argv=None):
    """Write one receipt for one plan, or none when no honest one is possible."""
    parser = image._Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--plan", type=Path, required=True, help="rows to judge, without secrets")
    parser.add_argument("--receipt", type=Path, required=True, help="replaced by this run's result")
    parser.add_argument("--scratch", type=Path, required=True, help="existing private folder")
    parser.add_argument("--now", type=_utc, help="fixed UTC time, only for a loopback service")
    parser.add_argument(
        "--tool-timeout",
        type=int,
        default=60,
        choices=range(1, MAX_TOOL_SECONDS + 1),
        metavar="SECONDS",
        help="longest time one signing tool may take (default 60)",
    )
    args = parser.parse_args(argv)
    args.clock = (lambda: args.now) if args.now else (lambda: datetime.now(UTC))
    try:
        stop = Interrupts()
        if resource:
            resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        return run(args, stop)
    except Stopped:
        sys.stderr.write("stopped\n")
    except Exception:  # noqa: BLE001 - never disclose a private diagnostic
        sys.stderr.write("invalid input, or scratch or receipt unavailable\n")
    return 2


if __name__ == "__main__":
    sys.exit(main())
