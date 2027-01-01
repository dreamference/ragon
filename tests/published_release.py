"""The last published release's own programs, and a candidate that they can update to.

What was published is not rebuilt: `Published` takes the release's files, checks them with the release
key as a user's installer does, and unpacks them. The release key's private half never leaves its owner,
so a published `ragon update` could only refuse a candidate that nobody has signed yet. `trusting`
therefore changes one thing in a copy of the program: the text of the key that it was built with, to the
key of `Candidate`, which has the same length. Every other byte is the published one's.

`release_host` is GitHub's release API on loopback, behind the same HTTPS name.

Needs RAGON_PREVIOUS_RELEASE, a folder with the published files, which
`python tests/published_release.py FOLDER` downloads, and RAGON_CANDIDATE_BIN, the built `ragon` with
the other programs beside it. Without them a test skips, and fails under RAGON_RELEASE_GATE=1.
"""

import gzip
import hashlib
import json
import os
import platform
import shutil
import ssl
import subprocess
import sys
import threading
import zipfile
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
import promotion_checksums  # noqa: E402 - the list of checksums as the release job makes it

RELEASE_KEY = ROOT / "ragon-rs" / "release-signing.pub"
NAMESPACE = "ragon-release"
HOST = "api.github.com"
REPO = "/repos/dreamference/ragon/releases"
LATEST = "https://github.com/dreamference/ragon/releases/latest/download"
TARGET = f"{platform.machine().replace('arm64', 'aarch64')}-unknown-linux-gnu"
# What every installation has, and what a node's `ragon web` looks for: without the last one it would ask
# the real GitHub for it. Others are replaced only where they are installed.
PROGRAMS = (
    "ragon",
    "codex-code-mode-host",
    "ragon-search",
    "ragon-fetch",
    "ragon-signal",
    "ragon-automation-run-one",
)
# Newer than any release. A dry run's own number can be older than the published one.
CANDIDATE_VERSION = "999.0.0"
# From here on a client keeps one sign-in; the older file with several reads as signed out.
ONE_PRIMARY = (0, 9, 12)


def given(variable, what):
    """The path that `variable` names; a skip without one, a failure under the release gate."""
    path = os.environ.get(variable)
    if not path:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(f"RAGON_RELEASE_GATE=1 but {variable} names no {what}")
        pytest.skip(f"set {variable} to the {what}")
    return Path(path).resolve(strict=True)


def key_text(public):
    """The base64 part of the one key in a `.pub` file."""
    lines = public.read_text(encoding="utf-8").splitlines()
    (line,) = [each for each in lines if each.strip() and not each.startswith("#")]
    return line.split()[1].encode()


def trusting(program, public):
    """`program` with the release key's text replaced by that of `public`."""
    old, new = key_text(RELEASE_KEY), key_text(public)
    assert len(old) == len(new)
    assert old in program, "the program does not carry the release key"
    return program.replace(old, new)


def place(path, body):
    """Installs a program at `path`."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(body)
    path.chmod(0o755)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def digests(folder):
    """What the programs in `folder` are, by name; the installer's own dot files are none."""
    return {each.name: sha256(each) for each in folder.iterdir() if each.name[0] != "."}


def checksums(text):
    """The digests of a list, by file name."""
    return {name: digest for digest, name in map(str.split, text.splitlines())}


def version_of(published):
    """The published release's number, for a comparison."""
    return tuple(map(int, published.version.split(".")[:3]))


class Published:
    """The files of the last published release, each checked against its signed list."""

    def __init__(self):
        self.folder = given("RAGON_PREVIOUS_RELEASE", "files of the last published release")
        sums = (self.folder / "SHA256SUMS").read_bytes()
        kind_and_key = b"ssh-ed25519 " + key_text(RELEASE_KEY)
        signers = b'release namespaces="' + NAMESPACE.encode() + b'" ' + kind_and_key + b"\n"
        read, write = os.pipe()
        with os.fdopen(write, "wb") as pipe:
            pipe.write(signers)
        signature = str(self.folder / "SHA256SUMS.sig")
        verify = ["ssh-keygen", "-Y", "verify", "-f", f"/dev/fd/{read}", "-I", "release"]
        verify += ["-n", NAMESPACE, "-s", signature]
        try:
            subprocess.run(verify, input=sums, pass_fds=(read,), capture_output=True, check=True)
        finally:
            os.close(read)
        self.sums = checksums(sums.decode())
        # From the release after 0.9.11.1 on the programs stand in their target's list only.
        targets = self.folder / f"ragon-{TARGET}.sha256sums"
        self.sums |= checksums(self.file(targets.name).read_text(encoding="utf-8"))

    def file(self, name):
        """A published file, as it was signed."""
        path = self.folder / name
        assert sha256(path) == self.sums[name], name
        return path

    @property
    def version(self):
        (wheel,) = [name for name in self.sums if name.endswith("-py3-none-any.whl")]
        return wheel.split("-")[1]

    def program(self, name):
        return gzip.decompress(self.file(f"{name}-{TARGET}.gz").read_bytes())

    def install(self, folder, public=None):
        """The published programs in `folder`; `ragon` trusts `public` when given."""
        for name in PROGRAMS:
            body = self.program(name)
            place(folder / name, trusting(body, public) if public and name == "ragon" else body)
        return folder / "ragon"

    def package(self, folder):
        """The published Python package, unpacked for PYTHONPATH."""
        with zipfile.ZipFile(self.file(f"dreamference-{self.version}-py3-none-any.whl")) as wheel:
            wheel.extractall(folder)
        return folder


class Candidate:
    """The built programs as a release signed with a key of this test."""

    def __init__(self, folder):
        binary = given("RAGON_CANDIDATE_BIN", "built ragon")
        self.programs = {name: binary.with_name(name) for name in PROGRAMS}
        self.folder, self.tag = folder / "payload", f"v{CANDIDATE_VERSION}"
        self.folder.mkdir(parents=True)
        self.signed = folder / "SHA256SUMS"  # beside the payload, as the release job keeps it
        self.key = folder / "key"
        self.assets = {}
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "test", "-f", str(self.key)],
            check=True,
        )
        for name, path in self.programs.items():
            self.add(f"{name}-{TARGET}.gz", gzip.compress(path.read_bytes(), 1))
        self.sign()

    @property
    def public(self):
        return self.key.with_suffix(".pub")

    def add(self, name, body):
        path = self.folder / name
        path.write_bytes(body)
        self.assets[name] = path

    def sign(self):
        """Writes the lists of checksums as the release job does, and signs the whole one."""
        programs = sorted(name for name in self.assets if name.endswith(".gz"))
        lines = [f"{sha256(self.assets[name])}  {name}\n" for name in programs]
        self.add(f"ragon-{TARGET}.sha256sums", "".join(lines).encode())
        self.signed.write_bytes(promotion_checksums.manifest(self.folder))
        signature = self.signed.with_suffix(".sig")
        signature.unlink(missing_ok=True)
        command = ["ssh-keygen", "-q", "-Y", "sign", "-f", str(self.key), "-n", NAMESPACE]
        subprocess.run([*command, str(self.signed)], check=True, capture_output=True)
        self.assets |= {"SHA256SUMS": self.signed, "SHA256SUMS.sig": signature}

    def installed(self):
        """What the programs of this candidate are once installed, by name."""
        return {name: sha256(path) for name, path in self.programs.items()}


@contextmanager
def release_host(candidate):
    """Serves `candidate` as the latest release; gives the environment that leads there.

    The environment's proxy takes connections to HOST only, so nothing else is reached by way of it.
    """
    assert RemoteCertificateAuthority.ensure(HOST)
    cert, key = RemoteCertificateAuthority.issue("published-release", [HOST])
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(cert, key)
    asked = []

    class Handler(BaseHTTPRequestHandler):
        timeout = 30

        def log_message(self, *_):
            return

        def do_CONNECT(self):
            if self.path != f"{HOST}:443":
                self.send_error(403)
                return
            self.send_response(200)
            self.end_headers()
            with tls.wrap_socket(self.connection, server_side=True) as tunnel:
                Handler(tunnel, self.client_address, self.server)
            self.close_connection = True

        def do_GET(self):
            asked.append(self.path)
            names = list(candidate.assets)
            if self.path == f"{REPO}/latest":
                assets = [
                    {"id": at, "name": name, "url": f"https://{HOST}{REPO}/assets/{at}"}
                    | {"size": candidate.assets[name].stat().st_size}
                    for at, name in enumerate(names)
                ]
                body = {"tag_name": candidate.tag, "draft": False, "assets": assets}
                self.reply(200, json.dumps(body).encode())
            elif self.path.startswith(f"{REPO}/assets/"):
                name = names[int(self.path.rsplit("/", 1)[1])]
                self.reply(200, candidate.assets[name].read_bytes())
            else:
                self.reply(404, b"{}")

        def reply(self, status, body):
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        worker.start()
        proxy = f"http://127.0.0.1:{server.server_port}"
        names = ("http_proxy", "https_proxy", "all_proxy")
        env = dict.fromkeys([*names, *map(str.upper, names)], proxy)
        env |= {"SSL_CERT_FILE": str(RemoteCertificateAuthority.ca_certificate())}
        env |= {"NO_PROXY": "127.0.0.1,localhost", "no_proxy": "127.0.0.1,localhost"}
        try:
            yield env, asked
        finally:
            server.shutdown()
            worker.join()


def tools(folder):
    """A PATH with only what an update starts, so nothing installed on this machine is found."""
    folder.mkdir()
    for name in ("sh", "ssh-keygen", "uname", "cat", "systemctl"):
        found = shutil.which(name)
        if name == "systemctl":
            place(folder / name, b"#!/bin/sh\nexit 1\n")  # no services here
        elif found:
            (folder / name).symlink_to(found)
    return str(folder)


def download(folder):
    """Downloads what `Published` needs of the last published release into `folder`."""
    folder.mkdir(parents=True, exist_ok=True)

    def get(name):
        command = ["curl", "--disable", "-fsSL", "--retry", "3", "-o", str(folder / name)]
        subprocess.run([*command, f"{LATEST}/{name}"], check=True)

    for name in ("SHA256SUMS", "SHA256SUMS.sig", f"ragon-{TARGET}.sha256sums"):
        get(name)
    signed = checksums((folder / "SHA256SUMS").read_text(encoding="utf-8"))
    get(next(name for name in signed if name.endswith("-py3-none-any.whl")))
    for name in PROGRAMS:
        get(f"{name}-{TARGET}.gz")


if __name__ == "__main__":
    download(Path(sys.argv[1]))
