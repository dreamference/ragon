"""Try one release package's existing hash tag with the publishing job's token."""

import argparse
import base64
import hashlib
import http.client
import json
import os
import re
import ssl
import sys
import tempfile
import time
from datetime import UTC, datetime
from email.utils import parsedate_to_datetime
from http import HTTPStatus
from pathlib import Path
from urllib.parse import urlencode

from rights_manifest import DEFAULT, InventoryError, grant_page, load

PIN = DEFAULT.parents[2] / "ragon-rs/vectors/model-registry.json"
PLATFORMS = {"image-write-gb10": "gb10", "image-write-hip": "strix-halo-linux"}
MEDIA = {
    "application/vnd.oci.image.index.v1+json",
    "application/vnd.oci.image.manifest.v1+json",
    "application/vnd.docker.distribution.manifest.list.v2+json",
    "application/vnd.docker.distribution.manifest.v2+json",
}
MAX_BYTES = 4 * 1024 * 1024
MAX_DELAY = 5
EXIT = {"green": 0, "red": 1, "missing": 2}


class ProbeError(Exception):
    """Closed outcome and cause suitable for a public receipt."""

    def __init__(self, outcome, cause):
        """Keep protocol diagnostics out of the exception."""
        self.outcome = outcome
        self.cause = cause


def _sha(raw):
    return "sha256:" + hashlib.sha256(raw).hexdigest()


def _delay(value):
    try:
        seconds = int(value)
    except ValueError:
        try:
            seconds = parsedate_to_datetime(value).timestamp() - time.time()
        except (ValueError, TypeError, OverflowError):
            seconds = 0
    return min(MAX_DELAY, max(0, seconds))


def tls_context():
    """Use the platform trust store without honoring a key-log destination."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.load_default_certs()
    return context


def request(host, method, path, headers, body=None):
    """No proxy, redirect handling, debug output, or response text in exceptions."""
    conn = http.client.HTTPSConnection(host, timeout=8, context=tls_context())
    conn.set_debuglevel(0)
    try:
        conn.request(method, path, body=body, headers=headers)
        with conn.getresponse() as response:
            raw = response.read(MAX_BYTES + 1)
            if len(raw) > MAX_BYTES:
                return 0, "", b"", 0
            return (
                response.status,
                response.getheader("Content-Type", ""),
                raw,
                _delay(response.getheader("Retry-After", "0")),
            )
    except (OSError, ValueError, http.client.HTTPException):
        return 0, "", b"", 0
    finally:
        conn.close()


def _denied(status, body):
    if status not in (401, 403):
        return False
    try:
        return any(
            error["code"] in ("DENIED", "insufficient_scope", "invalid_token", "write_package")
            for error in json.loads(body)["errors"]
        )
    except (ValueError, TypeError, KeyError, RecursionError):
        return False


def _pin(row, config):
    image = json.loads(config)["model"]["engines"]["ragon"]
    target = row["target"]
    ref = image["images"][PLATFORMS[row["id"]]]
    commit = image["engine_commit"]
    prefix, _, digest = ref.partition("@")
    if (
        prefix != target
        or not re.fullmatch(r"sha256:[0-9a-f]{64}", digest)
        or not re.fullmatch(r"[0-9a-f]{40}", commit)
    ):
        raise ProbeError("missing", "pin")
    host, package = target.split("/", 1)
    return host, package, digest, commit[:12]


SESSION = "session"
CONTROL_SESSION = "control-session"
PUT = "PUT"


class _Registry:
    def __init__(self, host, package, digest, media, attempts):
        self.host = host
        self.package = package
        self.base = f"/v2/{package}/manifests/"
        self.digest = digest
        self.media = media
        self.attempts = attempts
        self.headers = {}

    def call(self, stage, method, path, body=None):
        answer = request(self.host, method, path, self.headers, body)
        status = answer[0]
        expected = HTTPStatus.CREATED if method == PUT else HTTPStatus.OK
        result = "success" if status == expected else "unavailable"
        self.attempts.append({"step": stage, "result": result})
        return answer

    def read(self, stage, path):
        for attempt in range(2):
            status, kind, body, pause = self.call(stage, "GET", path)
            if status == HTTPStatus.OK:
                return kind, body
            if _denied(status, body):
                self.classify(stage)
            if attempt == 0:
                time.sleep(pause)
        raise ProbeError("missing", "unavailable")

    def classify(self, stage):
        if stage == CONTROL_SESSION:
            raise ProbeError("missing", "unavailable")
        position = len(self.attempts) - 1
        if stage == SESSION:
            self.open_session(CONTROL_SESSION, "pull")
        for attempt in range(2):
            status, kind, raw, pause = self.call("control", "GET", self.base + self.digest)
            if status == HTTPStatus.OK:
                if kind == self.media and _sha(raw) == self.digest:
                    self.attempts[position]["result"] = "denied"
                    raise ProbeError("red", "denied")
                break
            if attempt == 0:
                time.sleep(pause)
        raise ProbeError("missing", "unavailable")

    def authenticate(self, credential, read_only=False):
        actor = os.environ.get("GITHUB_ACTOR", "")
        token = os.environ.get(credential, "")
        if not actor or not token:
            raise ProbeError("missing", "credential")
        basic = base64.b64encode(f"{actor}:{token}".encode()).decode("ascii")
        self.headers = {"Authorization": "Basic " + basic}
        self.open_session(SESSION, "pull" if read_only else "pull,push")

    def open_session(self, stage, scope):
        path = "/token?" + urlencode(
            {"service": self.host, "scope": f"repository:{self.package}:{scope}"}
        )
        _, reply = self.read(stage, path)
        bearer = json.loads(reply)["token"]
        if (
            not isinstance(bearer, str)
            or not bearer
            or not re.fullmatch(r"[A-Za-z0-9._~+/=-]+", bearer)
        ):
            raise ProbeError("missing", "credential")
        self.headers = {
            "Authorization": "Bearer " + bearer,
            "Accept": ", ".join([self.media, *sorted(MEDIA - {self.media})]),
        }

    def manifest(self, reference, stage, expected=None):
        kind, raw = self.read(stage, self.base + reference)
        if expected is not None and raw != expected:
            raise ProbeError("red", "digest-mismatch")
        if kind != self.media:
            raise ProbeError("missing", "media-type")
        return raw

    def pinned_bytes(self):
        raw = self.manifest(self.digest, "pin")
        if _sha(raw) != self.digest:
            raise ProbeError("missing", "digest-mismatch")
        return raw

    def read_pinned_tag(self, tag):
        self.manifest(tag, "tag", self.pinned_bytes())

    def verify(self, tag, before_write=None):
        raw = self.pinned_bytes()
        for _ in range(2):
            self.manifest(tag, "tag", raw)
            self.headers["Content-Type"] = self.media
            if before_write is not None:
                before_write()
            status, _, reply, pause = self.call("write", PUT, self.base + tag, raw)
            if _denied(status, reply):
                self.classify("write")
            if status != HTTPStatus.CREATED:
                time.sleep(pause)
            self.manifest(tag, "readback", raw)
            if status == HTTPStatus.CREATED:
                return
        raise ProbeError("missing", "unavailable")


def _save(path, record):
    fd, name = tempfile.mkstemp(dir=path.parent)
    tmp = Path(name)
    try:
        with os.fdopen(fd, "w") as stream:
            json.dump(record, stream, sort_keys=True)
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        """Discard the original diagnostic, which can include a private argument."""
        self.exit(2, "invalid image probe arguments\n")


def main(argv=None, *, before_write=None, read_only=False):
    """Run one row and atomically replace its receipt in the attempt directory."""
    parser = _Parser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--row", required=True, choices=PLATFORMS)
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--pin", type=Path, default=PIN)
    parser.add_argument("--media-type", required=True, choices=sorted(MEDIA))
    parser.add_argument("--receipts", required=True, type=Path)
    args = parser.parse_args(argv)
    try:
        inventory = load(args.manifest)
        row = inventory[args.row]
    except InventoryError as error:
        sys.stderr.write(f"{error}\n")
        return 2
    path = args.receipts / (args.row + ".json")
    try:
        path.unlink(missing_ok=True)
        if not path.parent.is_dir():
            raise OSError
    except OSError:
        sys.stderr.write("receipt unavailable\n")
        return 2
    attempts = []
    binding = {
        "inventory_digest": _sha(json.dumps(inventory, sort_keys=True).encode()),
        "probe_digest": _sha(Path(__file__).read_bytes()),
    }
    try:
        config = args.pin.read_bytes()
        binding["configuration_digest"] = _sha(config + b"\0" + args.media_type.encode())
        host, package, digest, tag = _pin(row, config)
        binding.update(pin_digest=digest, hash_tag=tag)
        registry = _Registry(host, package, digest, args.media_type, attempts)
        registry.authenticate(row["credential"], read_only)
        if read_only:
            registry.read_pinned_tag(tag)
            raise ProbeError("missing", "deferred")
        registry.verify(tag, before_write)
        outcome, cause = "green", "verified"
    except ProbeError as result:
        outcome, cause = result.outcome, result.cause
    except (OSError, ValueError, KeyError, TypeError, AttributeError, RecursionError):
        outcome, cause = "missing", "invalid-input"
    record = {
        **binding,
        "id": args.row,
        "target": row["target"],
        "credential": row["credential"],
        "environment": row["environment"],
        "job": row["job"],
        "workflow": row["workflow"],
        "time": datetime.now(UTC).isoformat(),
        "outcome": outcome,
        "cause": cause,
        "attempts": attempts,
        "grant_page": grant_page(row),
    }
    try:
        _save(path, record)
    except OSError:
        sys.stderr.write("receipt unavailable\n")
        return 2
    return EXIT[outcome]


if __name__ == "__main__":
    sys.exit(main())
