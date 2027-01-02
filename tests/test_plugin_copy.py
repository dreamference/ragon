"""The copy job and the offline build gate, exercised through their commands."""

import gzip
import io
import json
import os
import re
import select
import subprocess
import sys
import tarfile
import threading
from collections.abc import Iterator
from contextlib import contextmanager
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Final

import pytest
import yaml

ROOT: Final = Path(__file__).resolve().parents[1]
SCRIPT: Final = ROOT / "scripts/plugin_copy.py"
WORKFLOW: Final = ROOT / ".github/workflows/plugin-copy.yml"
ARCHIVE: Final = "plugins-mirror.tar.zst"
SUM: Final = ARCHIVE + ".sha256"
NOW: Final = "2001-01-01T12:00:00Z"
PIN: Final = "a" * 40
DROPPED: Final = ("amber", "bronze", "copper")


def digest(data: bytes) -> str:
    return sha256(data).hexdigest()


def tar_bytes(files: dict[str, bytes], link: str = "") -> bytes:
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w") as archive:
        for name, body in sorted(files.items()):
            member = tarfile.TarInfo(name)
            member.size = len(body)
            archive.addfile(member, io.BytesIO(body))
        if link:
            member = tarfile.TarInfo(link)
            member.type = tarfile.SYMTYPE
            member.linkname = "plugin.json"
            archive.addfile(member)
    return stream.getvalue()


def compress(data: bytes, *, decompress: bool = False) -> bytes:
    return subprocess.run(
        ["zstd", "-qd" if decompress else "-q", "-c"],
        input=data,
        capture_output=True,
        check=True,
        timeout=5,
    ).stdout


def unpack(data: bytes) -> dict[str, bytes]:
    with tarfile.open(fileobj=io.BytesIO(compress(data, decompress=True))) as archive:
        members = {}
        for member in archive:
            body = archive.extractfile(member)
            assert body is not None, member.name
            members[member.name] = body.read()
        return members


def source_archive(case: str = "") -> tuple[bytes, list[dict[str, str]]]:
    licenses = {
        "fern": "MIT",
        "moss": "Apache-2.0",
        "amber": "Proprietary",
        "bronze": "",
        "copper": "Example-Unknown",
    }
    files = {}
    pins = []
    for name, license_id in licenses.items():
        doc = {"name": name, "version": "1.0", **({"license": license_id} if license_id else {})}
        tree = {".codex-plugin/plugin.json": json.dumps(doc).encode()}
        if name in {"fern", "moss"}:
            bundle = io.BytesIO()
            with gzip.GzipFile(fileobj=bundle, mode="wb", mtime=0) as compressed:
                compressed.write(tar_bytes(tree))
            pins.append({**doc, "sha256": digest(bundle.getvalue())})
        files.update({f"example/plugins/{name}/{path}": body for path, body in tree.items()})
    if case == "path":
        files["example/plugins/fern/../local-marker"] = b"fixture marker"
    if case == "duplicate":
        entry = {"name": "fern", "source": {"source": "local", "path": "./plugins/fern"}}
        files["example/.agents/plugins/marketplace.json"] = json.dumps(
            {"plugins": [entry, entry]}
        ).encode()
    link = "example/plugins/fern/.codex-plugin/shortcut" if case == "link" else ""
    return gzip.compress(tar_bytes(files, link), mtime=0), pins


class Source:
    def __init__(self) -> None:
        self.body = b""
        self.path = ""
        self.requests: list[str] = []


@contextmanager
def source_server() -> Iterator[tuple[Source, str]]:
    fixture = Source()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            fixture.requests.append(self.path)
            self.send_response(200 if self.path == fixture.path else 404)
            self.end_headers()
            if self.path == fixture.path:
                self.wfile.write(fixture.body)

        def log_message(self, _format: str, *args: object) -> None:
            return

    with ThreadingHTTPServer(("localhost", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        try:
            yield fixture, f"http://localhost:{server.server_port}"
        finally:
            server.shutdown()
            thread.join(timeout=5)


def child_environment(tmp_path: Path) -> dict[str, str]:
    # Instrument the interpreter and transport boundary. The command still runs its real code.
    (tmp_path / "sitecustomize.py").write_text(
        "import ipaddress, os, sys\n"
        "from pathlib import Path\n"
        "def observe(event, args):\n"
        "    if event == 'socket.getaddrinfo' and args[0] != 'localhost':\n"
        "        Path(os.environ['ATTEMPTS']).touch()\n"
        "        raise OSError('fixture refused DNS')\n"
        "    if event == 'socket.connect':\n"
        "        address = args[1]\n"
        "        if not (isinstance(address, tuple)\n"
        "                and (address[0] == 'localhost' or ipaddress.ip_address(address[0]).is_loopback)\n"
        "                and str(address[1]) == os.environ.get('FIXTURE_PORT')):\n"
        "            Path(os.environ['ATTEMPTS']).touch()\n"
        "            raise OSError('fixture refused connection')\n"
        "    if event == 'open' and os.environ.get('PAUSE_COPY') and isinstance(args[0], str):\n"
        f"        if Path(args[0]).name == {SUM!r} and args[2] & os.O_ACCMODE:\n"
        f"            archive = Path(args[0]).with_name({ARCHIVE!r})\n"
        "            if archive.is_file() and archive.stat().st_size:\n"
        "                os.write(int(os.environ.pop('PAUSE_COPY')), b'1')\n"
        "                sys.stdin.readline()\n"
        "sys.addaudithook(observe)\n",
    )
    return {
        "PATH": os.environ["PATH"],
        "HOME": str(tmp_path),
        "TMPDIR": str(tmp_path),
        "PYTHONPATH": str(tmp_path),
        "ATTEMPTS": str(tmp_path / "attempts"),
        "http_proxy": "http://localhost:1",
        "https_proxy": "http://localhost:1",
        "no_proxy": "localhost",
    }


class CopyRig:
    def __init__(self, root: Path, source: Source, address: str) -> None:
        self.root, self.source, self.address = root, source, address
        self.env = child_environment(root)
        self.maker_env = dict(self.env, FIXTURE_PORT=address.rsplit(":", 1)[1])
        self.pins, self.directory = root / "pins.json", root / "copy"
        self.archive = self.directory / ARCHIVE

    def command(self, action: str, *args: str, now: str = NOW) -> list[str]:
        common = ["--pins", str(self.pins), "--copy-dir", str(self.directory)]
        common += ["--now", now] if now else []
        source = ["--source-base-url", self.address] if action == "make" else []
        return [sys.executable, str(SCRIPT), action, *common, *source, *args]

    def run(self, action: str, *args: str, now: str = NOW) -> subprocess.CompletedProcess[str]:
        env = self.maker_env if action == "make" else self.env
        return run(self.command(action, *args, now=now), env)

    def offline(self) -> None:
        assert not Path(self.env["ATTEMPTS"]).exists()
        assert self.source.requests == [self.source.path]

    def no_upstream_on_disk(self) -> None:
        for path in self.root.rglob("*"):
            if path.is_file():
                assert self.source.body not in path.read_bytes(), path


def run(command: list[str], env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command, env=env, cwd=env["HOME"], capture_output=True, text=True, timeout=10, check=False
    )


@pytest.fixture(name="rig")
def copy_rig(tmp_path: Path) -> Iterator[CopyRig]:
    with source_server() as (source, address):
        rig = CopyRig(tmp_path, source, address)
        set_source(source, rig.pins)
        yield rig


def succeeded(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0, result.stdout + result.stderr


def refused(result: subprocess.CompletedProcess[str], reason: str) -> None:
    assert result.returncode == 1, result.stdout + result.stderr
    output = (result.stdout + result.stderr).lower()
    assert "own copy" in output and reason in output, output


def write_json(path: Path, doc: object) -> Path:
    path.write_text(json.dumps(doc))
    return path


def set_source(server: Source, pins: Path, case: str = "") -> Path:
    server.path = f"/example/plugins/tar.gz/{PIN}"
    server.body, plugins = source_archive(case)
    if case == "plugin sum":
        plugins[0]["sha256"] = "0" * 64
    return write_json(
        pins,
        {
            "schema": 1,
            "pinned_date": "2000-10-01",
            "upstream_commit": PIN,
            "upstream_tarball_url": "https://source.example.invalid" + server.path,
            "allowed_hosts": ["source.example.invalid"],
            "upstream_tarball_sha256": "0" * 64 if case == "upstream sum" else digest(server.body),
            "plugins": plugins,
        },
    )


def test_an_old_or_damaged_copy_is_not_used_and_only_free_plugins_are_kept(rig: CopyRig) -> None:
    result = rig.run("make")
    succeeded(result)
    rig.offline()
    assert all(name in result.stdout + result.stderr for name in DROPPED)
    archive = rig.archive.read_bytes()
    assert (rig.directory / SUM).read_text().split() == [digest(archive), ARCHIVE]
    assert json.loads((rig.directory / "copy.json").read_text())["created_at"] == NOW
    members = unpack(archive)
    manifest = json.loads(members["manifest.json"])
    plugins = manifest["plugins"]
    assert manifest["upstream_commit"] == PIN
    assert {plugin["name"]: plugin["license"] for plugin in plugins} == {
        "fern": "MIT",
        "moss": "Apache-2.0",
    }
    assert set(members) == {
        "manifest.json",
        "catalogue.json",
        *(plugin["path"] for plugin in plugins),
    }
    pins = {entry["name"]: entry["sha256"] for entry in json.loads(rig.pins.read_text())["plugins"]}
    for plugin in plugins:
        assert digest(members[plugin["path"]]) == plugin["sha256"] == pins[plugin["name"]]
    assert {entry["name"] for entry in json.loads(members["catalogue.json"])["plugins"]} == {
        "fern",
        "moss",
    }
    rig.no_upstream_on_disk()
    succeeded(rig.run("check", now="2001-01-31T12:00:00Z"))
    refused(rig.run("check", now="2001-01-31T12:00:01Z"), "old")
    refused(rig.run("check", now=""), "old")
    rig.archive.write_bytes(archive[: len(archive) // 2])
    refused(rig.run("check"), "sum")
    rig.offline()


@pytest.mark.parametrize(
    ("case", "reason"),
    [
        ("legacy pins", "sha256"),
        ("upstream sum", "sha256"),
        ("plugin sum", "fern"),
        ("path", "member"),
        ("link", "member"),
        ("duplicate", "duplicate"),
    ],
)
def test_make_rejects_bad_source(rig: CopyRig, case: str, reason: str) -> None:
    set_source(rig.source, rig.pins, case)
    if case == "legacy pins":
        pins = json.loads(rig.pins.read_text())
        del pins["upstream_tarball_sha256"]
        write_json(rig.pins, pins)
    result = rig.run("make")
    assert result.returncode == 1, result.stdout + result.stderr
    assert reason in (result.stdout + result.stderr).lower(), result
    assert not rig.archive.exists()
    rig.no_upstream_on_disk()
    assert not Path(rig.env["ATTEMPTS"]).exists()
    assert rig.source.requests == ([] if case == "legacy pins" else [rig.source.path])


@pytest.mark.parametrize(
    ("case", "reason"),
    [
        ("missing", "missing"),
        ("legacy", "metadata"),
        ("old", "old"),
        ("future", "future"),
        ("cut", "sum"),
        ("other pin", "pin"),
        ("changed", "sum"),
        ("sum name", "name"),
        ("red", "success"),
        ("branch", "main"),
        ("receipt", "receipt"),
    ],
)
def test_install_refuses_unusable_copies_offline(rig: CopyRig, case: str, reason: str) -> None:
    succeeded(rig.run("make"))
    pins, directory, archive = rig.pins, rig.directory, rig.archive
    receipt = write_json(
        rig.root / "run.json",
        {
            "head_branch": "example" if case == "branch" else "main",
            "conclusion": "failure" if case == "red" else "success",
        },
    )
    if case == "missing":
        archive.unlink()
    if case == "legacy":
        (directory / "copy.json").unlink()
    if case == "receipt":
        receipt.unlink()
    if case == "cut":
        archive.write_bytes(archive.read_bytes()[:20])
    if case == "other pin":
        pins.write_text(pins.read_text().replace(PIN, "b" * 40))
    if case in {"changed", "sum name"}:
        if case == "changed":
            members = unpack(archive.read_bytes())
            members["plugins/moss/source.tar.gz"] = b"changed plugin"
            archive.write_bytes(compress(tar_bytes(members)))
        name = "other.tar.zst" if case == "sum name" else ARCHIVE
        if case == "sum name":
            (directory / name).write_bytes(archive.read_bytes())
        (directory / SUM).write_text(f"{digest(archive.read_bytes())}  {name}\n")
    now = {"old": "2001-02-01T12:00:00Z", "future": "2001-01-01T11:59:59Z"}.get(case, NOW)
    out = rig.root / "dist"
    refused(rig.run("install", "--run-receipt", str(receipt), "--out", str(out), now=now), reason)
    assert not (out / ARCHIVE).exists()
    rig.offline()


def install_for_shipping(
    rig: CopyRig, out: Path, now: str = NOW
) -> subprocess.CompletedProcess[str]:
    receipt = write_json(
        rig.root / "run.json",
        {
            "path": ".github/workflows/plugin-copy.yml",
            "head_branch": "main",
            "conclusion": "success",
            "head_sha": PIN,
            "status": "completed",
            "event": "schedule",
            "repository": {"id": 123},
            "head_repository": {"id": 123},
        },
    )
    return rig.run("install", "--run-receipt", str(receipt), "--out", str(out), now=now)


def test_non_utf8_checksum_reports_own_copy(rig: CopyRig) -> None:
    succeeded(rig.run("make"))
    sidecar = rig.directory / SUM
    sidecar.write_bytes(b"\xff" + sidecar.read_bytes()[1:])
    out = rig.root / "dist"
    refused(rig.run("check"), "sum")
    refused(install_for_shipping(rig, out), "sum")
    assert not out.exists()
    rig.offline()


def test_install_reports_own_copy_when_the_output_cannot_be_written(rig: CopyRig) -> None:
    succeeded(rig.run("make"))
    out = rig.root / "dist"
    out.write_bytes(b"existing file")
    refused(install_for_shipping(rig, out), "fileexistserror")
    assert out.read_bytes() == b"existing file"
    rig.offline()


@pytest.mark.parametrize("field", ["created_at", "schema", "plugins"])
def test_copy_metadata_must_match_the_archive(rig: CopyRig, field: str) -> None:
    succeeded(rig.run("make"))
    metadata = rig.directory / "copy.json"
    now = NOW
    if field == "created_at":
        now = "2001-03-01T12:00:00Z"
        refused(rig.run("check", now=now), "old")
        metadata.write_bytes(metadata.read_bytes().replace(b"2001-01-01", b"2001-03-01"))
    else:
        contents = json.loads(metadata.read_bytes())
        del contents[field]
        write_json(metadata, contents)
    out = rig.root / "dist"
    refused(rig.run("check", now=now), "metadata")
    refused(install_for_shipping(rig, out, now), "metadata")
    assert not out.exists()
    rig.offline()


@contextmanager
def paused_maker(rig: CopyRig) -> Iterator[subprocess.Popen[str]]:
    read_fd, write_fd = os.pipe()
    try:
        with subprocess.Popen(
            rig.command("make"),
            env=dict(rig.maker_env, PAUSE_COPY=str(write_fd)),
            cwd=rig.root,
            pass_fds=(write_fd,),
            stdin=subprocess.PIPE,
            text=True,
        ) as maker:
            try:
                read_stage_signal(read_fd)
                yield maker
            finally:
                maker.kill()
                maker.wait(timeout=5)
    finally:
        os.close(read_fd)
        os.close(write_fd)


def read_stage_signal(read_fd: int) -> None:
    assert select.select([read_fd], [], [], 5)[0], "maker did not stage archive before sum"
    assert os.read(read_fd, 1) == b"1"


def test_interrupted_make_is_refused_and_retry_publishes_one_complete_copy(rig: CopyRig) -> None:
    with paused_maker(rig):
        refused(rig.run("check"), "missing")
        rig.no_upstream_on_disk()
    rig.no_upstream_on_disk()
    succeeded(rig.run("make"))
    succeeded(rig.run("check"))


def test_two_makers_leave_one_verified_generation(rig: CopyRig) -> None:
    now = "2001-01-02T12:00:00Z"
    with (
        paused_maker(rig) as first,
        subprocess.Popen(
            rig.command("make", now=now),
            cwd=rig.root,
            env=rig.maker_env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        ) as second,
    ):
        try:
            first.communicate(input="\n", timeout=10)
            assert first.returncode == 0
            output, error = second.communicate(timeout=10)
            assert second.returncode == 0 or (
                second.returncode == 1 and "busy" in (output + error).lower()
            ), output + error
        finally:
            if second.poll() is None:
                second.kill()
    succeeded(rig.run("check", now=now))
    rig.no_upstream_on_disk()


def assert_upload_follows_check(job: dict, index: int) -> None:
    check = [
        step
        for step in job["steps"][:index]
        if re.search(r"^\s*python3?\s+scripts/plugin_copy\.py\s+check\b", step.get("run", ""), re.M)
    ]
    assert len(check) == 1, "plugins-copy upload needs a preceding check command"
    assert not ({"if", "continue-on-error"} & check[0].keys())
    assert not re.search(r"--help|\|\||;|set\s+\+e", check[0]["run"])


def test_copy_workflow_runs_main_only_with_pinned_actions_and_checks_before_upload() -> None:
    workflow = yaml.load(WORKFLOW.read_text(), Loader=yaml.BaseLoader)
    triggers = workflow["on"]
    assert {"schedule", "push"} <= triggers.keys() <= {"schedule", "push", "workflow_dispatch"}
    assert triggers["push"]["branches"] == ["main"]
    assert ".github/release-plugins-mirror.json" in triggers["push"]["paths"]
    minute, hour, day, month, weekday = triggers["schedule"][0]["cron"].split()
    assert minute.isdigit() and hour.isdigit() and day == month == "*" and weekday.isdigit()
    assert len(triggers["schedule"]) == 1
    assert workflow.get("permissions") in ({}, {"contents": "read"})
    uploads = []
    for job in workflow["jobs"].values():
        assert job["if"].strip().removeprefix("${{").removesuffix("}}").strip() in {
            "github.ref == 'refs/heads/main'",
            "'refs/heads/main' == github.ref",
        }
        assert job.get("permissions", {}) in ({}, {"contents": "read"})
        steps = job["steps"]
        for index, step in enumerate(steps):
            action = step.get("uses", "")
            assert not action or re.fullmatch(r"[^@]+@[0-9a-f]{40}", action)
            if action.startswith("actions/upload-artifact@"):
                uploads.append(step["with"]["name"])
                assert not ({"if", "continue-on-error"} & step.keys())
                assert "continue-on-error" not in job
                assert_upload_follows_check(job, index)
    assert uploads == ["plugins-copy"]
