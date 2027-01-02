"""F10 command contract, with a loopback stand-in for the artifact host."""

import hashlib
import io
import json
import os
import stat
import subprocess
import sys
import threading
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/build_store.py"
REPOSITORY = "example/product"
API = f"/repos/{REPOSITORY}"
VERSION = "1.2.3"
NOW = 1_800_000_000
LIFE = 14 * 86400
IMAGE = "20270101.1"
PROGRAMS = {"ragon": b"first program\n", "ragon-fetch": b"second program\n"}
CHECKS = dict.fromkeys(
    ("declared_checkout", "clean_environment", "offline_compile", "declared_dependencies"), True
)
RUN = "/runs/10"
JOB = RUN + "/attempts/2/jobs/11"
DOWNLOAD = "/artifacts/12/zip"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def pack(files, extra=None):
    stream = io.BytesIO()
    with zipfile.ZipFile(stream, "w") as archive:
        for name, data in files.items():
            archive.writestr(name, data)
        if extra == "link":
            link = zipfile.ZipInfo("programs/link")
            link.create_system = 3
            link.external_attr = (stat.S_IFLNK | 0o777) << 16
            archive.writestr(link, "ragon")
        if extra == "outside":
            archive.writestr("../escaped", b"outside")
    return stream.getvalue()


class ArtifactHost(ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("localhost", 0), ArtifactRequest)
        self.answers = {}
        self.reads = []
        self.uploads = {}
        self.fail_transfer = False
        self.on_download = None
        self.upload_waiting = threading.Event()
        self.release_upload = threading.Event()
        self.writes = threading.Lock()
        self.hold_run = None

    @property
    def url(self):
        return f"http://localhost:{self.server_port}"


class ArtifactRequest(BaseHTTPRequestHandler):
    def log_message(self, *_):
        return

    def reply(self, status, data):
        body = data if isinstance(data, bytes) else json.dumps(data).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header(
            "Content-Type", "application/zip" if isinstance(data, bytes) else "application/json"
        )
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        route = self.path.removeprefix(API)
        self.server.reads.append(route)
        if route == "/artifacts":
            route += "?page=1"
        if route == DOWNLOAD and self.server.on_download:
            self.server.on_download()
        status, data = self.server.answers.get(route, (404, {}))
        self.reply(status, data)

    def do_POST(self):
        url = urlsplit(self.path)
        if url.path != API + "/artifacts":
            self.reply(404, {})
            return
        if self.headers.get("If-None-Match") != "*":
            self.reply(428, {})
            return
        fields = parse_qs(url.query)
        name, run, attempt, job, expires = (
            fields[key][0] for key in ("name", "run", "attempt", "job", "expires_at")
        )
        size = int(self.headers["Content-Length"])
        if self.server.fail_transfer:
            self.rfile.read(size // 2)
            self.close_connection = True
            return
        body = self.rfile.read(size)
        if run == self.server.hold_run:
            self.server.upload_waiting.set()
            if not self.server.release_upload.wait(8):
                self.reply(503, {})
                return
        with self.server.writes:
            if name in self.server.uploads:
                self.reply(409, {})
                return
            self.server.uploads[name] = (run, attempt, job, int(expires), body)
        self.reply(201, {"id": 13})


class Scenario:
    def __init__(self, path, host):
        self.path = path
        self.host = host
        self.repo = path / "repo"
        self.repo.mkdir()
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(path),
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
            "ImageOS": "example-linux",
            "ImageVersion": IMAGE,
            "NO_PROXY": "*",
        }
        self.git("init", "-q", "--initial-branch=main")
        manifest = self.repo / ".github/build-inputs.toml"
        manifest.parent.mkdir()
        probes = "\n".join(
            f"{field} = {json.dumps([sys.executable, '--version'])}"
            for field in ("rustc", "linker", "library", "node", "python")
        )
        manifest.write_text(
            'form = 1\nshown_id = false\npaths = ["source"]\nenvironment = []\n'
            f"[targets.linux-x64.machine]\n{probes}\n",
            encoding="utf-8",
        )
        (self.repo / "source").write_text("declared compiler input\n", encoding="utf-8")
        self.git("add", ".")
        self.made_on = self.commit("source")
        self.abandoned = self.commit("abandoned")
        self.git("reset", "--hard", self.made_on)
        self.head = self.commit("approved")
        command = [
            sys.executable,
            str(ROOT / "scripts/build_fingerprint.py"),
            "--target=linux-x64",
            f"--repo={self.repo}",
            f"--commit={self.head}",
            f"--version={VERSION}",
        ]
        fingerprint = subprocess.check_output(
            [*command, "--features=web", "--profile=release", "--explain"], env=self.env, timeout=10
        )
        parts = json.loads(fingerprint)
        self.name = f"built-linux-x64-{parts['name']}"
        self.list = parts | {"version": VERSION, "compiled_at": NOW - 60}
        self.inputs = path / "fingerprint.json"
        self.inputs.write_bytes(fingerprint)
        self.checks = path / "checks.json"
        self.checks.write_text(json.dumps(CHECKS), encoding="utf-8")
        self.clock = path / "clock"
        self.set_clock(NOW)
        self.output = path / "output"
        self.programs = path / "programs"
        self.programs.mkdir()
        for name, data in PROGRAMS.items():
            (self.programs / name).write_bytes(data)
        self.producer = {
            "repository": REPOSITORY,
            "workflow": "release.yml",
            "event": "workflow_dispatch",
            "branch": "main",
            "commit": self.made_on,
            "attempt": 2,
        }
        self.job = {
            "role": "build",
            "conclusion": "success",
            "hosted": True,
            "image_version": IMAGE,
        }
        self.record = {
            "id": 12,
            "name": self.name,
            "run": 10,
            "attempt": 2,
            "job": 11,
            "expired": False,
        }
        self.archive()
        self.answer(RUN, self.producer)
        self.answer(JOB, self.job)
        for run in (20, 21):
            self.answer(f"/runs/{run}", self.producer | {"commit": self.head, "attempt": 1})
            self.answer(f"/runs/{run}/attempts/1/jobs/22", self.job | {"conclusion": None})

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "user.name=Example", "-c", "user.email=example@example.invalid", *args],
            cwd=self.repo,
            env=self.env,
            text=True,
            timeout=10,
        ).strip()

    def commit(self, message):
        self.git("commit", "-qm", message, "--allow-empty")
        return self.git("rev-parse", "HEAD")

    def set_clock(self, now):
        self.clock.write_text(str(now), encoding="ascii")

    def answer(self, route, data, status=200):
        self.host.answers[route] = status, data

    def page(self, entries, *, page=1, next_page=None):
        self.answer(f"/artifacts?page={page}", {"artifacts": entries, "next_page": next_page})

    def archive(self, *, extra=None, **changes):
        sums = "".join(f"{sha(data)}  programs/{name}\n" for name, data in PROGRAMS.items())
        files = {f"programs/{name}": data for name, data in PROGRAMS.items()}
        files.update(
            {"SHA256SUMS": sums.encode(), "build-list.json": json.dumps(self.list).encode()}
        )
        data = pack(files | changes, extra)
        self.record["digest"] = f"sha256:{sha(data)}"
        self.answer(DOWNLOAD, data)

    def args(self, command, **options):
        assert SCRIPT.is_file(), "scripts/build_store.py is missing (F10 implementation pending)"
        args = {
            "host-url": self.host.url,
            "repository": REPOSITORY,
            "repo": self.repo,
            "commit": self.head,
            "version": VERSION,
            "fingerprint": self.inputs,
            "clock": self.clock,
        }
        args.update(run=20, attempt=1, job=22, runner="hosted")
        if command == "lookup":
            args["output"] = self.output
        else:
            args.update(programs=self.programs, checks=self.checks, origin="built")
            args["compiled-at"] = self.list["compiled_at"]
        args.update(options)
        flags = [f"--{name}={value}" for name, value in args.items() if value is not None]
        return [sys.executable, str(SCRIPT), command, *flags]

    def call(self, command, **options):
        done = subprocess.run(
            self.args(command, **options), env=self.env, capture_output=True, text=True, timeout=12
        )
        return self.result(done.returncode, done.stdout, done.stderr)

    @staticmethod
    def result(status, stdout, stderr):
        assert status == 0, stderr
        return json.loads(stdout)

    def miss(self, question):
        result = self.call("lookup")
        assert result["decision"] == "build"
        assert result["question"] == question
        assert not self.output.exists()

    def hit(self):
        assert self.call("lookup")["decision"] == "use"
        assert {file.name: file.read_bytes() for file in self.output.iterdir()} == PROGRAMS

    def skip(self, **options):
        assert self.call("write", **options)["decision"] == "skip"
        assert not self.host.uploads


@pytest.fixture
def store(tmp_path):
    with ArtifactHost() as host:
        server = threading.Thread(target=host.serve_forever, kwargs={"poll_interval": 0.01})
        server.start()
        try:
            world = Scenario(tmp_path, host)
            world.page([world.record])
            yield world
        finally:
            host.release_upload.set()
            host.shutdown()
            server.join(timeout=3)


@pytest.mark.parametrize("workflow", ["release.yml", "release-candidate.yml"])
def test_good_entry_from_approved_history_is_used(store, workflow):
    store.producer["workflow"] = workflow
    if workflow == "release.yml":
        store.producer["commit"] = store.head
    else:
        store.producer["branch"] = "release/1.2.3"
    store.set_clock(store.list["compiled_at"] + LIFE - 1)
    store.hit()


@pytest.mark.parametrize(
    ("route", "field", "no", "question"),
    [
        (RUN, "event", "push", 1),
        (RUN, "commit", "a" * 40, 2),
        (JOB, "conclusion", "failure", 3),
        ("record", "digest", "sha256:" + "a" * 64, 4),
        ("list", "version", "1.2.4", 5),
        (JOB, "hosted", False, 6),
    ],
)
@pytest.mark.parametrize("readable", [True, False], ids=["no", "unreadable"])
def test_each_no_and_each_error_means_build(store, route, field, no, question, readable):
    value = no if readable else {"unexpected": True}
    if route == "record":
        store.record[field] = value
    elif route == "list":
        store.list[field] = value
        store.archive()
    else:
        status, data = store.host.answers[route]
        store.answer(route, data | {field: value}, status)
    store.miss(question)


@pytest.mark.parametrize(
    ("route", "status", "data", "question"),
    [
        ("/artifacts?page=1", 503, {}, 5),
        ("/artifacts?page=1", 200, b"{", 5),
        ("/artifacts?page=1", 200, {"artifacts": [], "next_page": None}, 5),
        (RUN, 503, {}, 1),
        (JOB, 503, {}, 3),
        (DOWNLOAD, 404, {}, 4),
    ],
)
def test_missing_or_unavailable_host_answers_mean_build(store, route, status, data, question):
    store.answer(route, data, status)
    store.miss(question)


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("branch", "feature/other"),
        ("branch", "release/trial"),
        ("repository", "example/fork"),
        ("workflow", "trial.yml"),
        ("workflow", "night.yml"),
    ],
)
def test_foreign_producers_are_refused_even_on_the_same_commit(store, field, value):
    store.producer["commit"] = store.head
    store.producer[field] = value
    store.miss(1)


def test_commit_that_left_history_is_refused(store):
    store.producer["commit"] = store.abandoned
    store.miss(2)


@pytest.mark.parametrize("uploader", [1, 2])
def test_success_of_another_attempt_cannot_vouch_for_uploader(store, uploader):
    store.record["attempt"] = uploader
    older_job = store.job.copy()
    store.answer(RUN + "/attempts/1/jobs/11", older_job)
    (older_job if uploader == 1 else store.job)["conclusion"] = "failure"
    store.miss(3)


def test_old_entry_without_attempt_cannot_be_used(store):
    del store.record["attempt"]
    store.miss(3)


@pytest.mark.parametrize(
    ("field", "value"),
    [
        ("target", "linux-arm64"),
        ("name", "a" * 64),
        *((part, "a" * 64) for part in ("source", "settings", "machine")),
    ],
)
def test_good_sums_do_not_excuse_a_different_list(store, field, value):
    store.list[field] = value
    store.archive()
    store.miss(5)


def test_good_upload_digest_does_not_excuse_a_changed_program(store):
    store.archive(**{"programs/ragon-fetch": b"changed after the sums were made"})
    store.miss(4)


@pytest.mark.parametrize("extra", ["outside", "link"])
def test_unsafe_archive_is_refused_without_writing_any_program(store, extra):
    store.archive(extra=extra)
    store.miss(4)
    assert not list(store.path.rglob("escaped"))


@pytest.mark.parametrize("expiration", ["host", "compile-age", "during-download"])
def test_expired_entries_are_never_used(store, expiration):
    expires = store.list["compiled_at"] + LIFE
    if expiration == "host":
        store.record["expired"] = True
    else:
        store.set_clock(expires - 1 if expiration == "during-download" else expires)
        if expiration == "during-download":
            store.host.on_download = lambda: store.set_clock(expires)
    store.miss(4)


def test_lookup_follows_pages_until_it_finds_the_entry(store):
    store.page([store.record | {"name": "built-linux-x64-other"}], next_page=2)
    store.page([store.record], page=2)
    store.hit()
    assert "/artifacts?page=2" in store.host.reads


@pytest.mark.parametrize("runner", [None, "own", "hosted"])
def test_default_own_or_unknown_image_cannot_use_or_store(store, runner):
    if runner == "hosted":
        del store.env["ImageVersion"]
    result = store.call("lookup", runner=runner)
    assert (result["decision"], result["question"]) == ("build", 6)
    assert not store.output.exists()
    store.page([])
    store.skip(runner=runner)


@pytest.mark.parametrize("workflow", ["release.yml", "release-candidate.yml"])
def test_write_publishes_one_complete_upload_with_original_compile_time(store, workflow):
    store.page([])
    store.answer(
        "/runs/20", store.producer | {"workflow": workflow, "attempt": 1, "commit": store.head}
    )
    store.set_clock(store.list["compiled_at"] + LIFE - 1)
    assert store.call("write")["decision"] == "stored"
    assert list(store.host.uploads) == [store.name]
    run, attempt, job, expires, body = store.host.uploads[store.name]
    assert (run, attempt, job, expires) == ("20", "1", "22", store.list["compiled_at"] + LIFE)
    with zipfile.ZipFile(io.BytesIO(body)) as archive:
        assert set(archive.namelist()) == {
            "build-list.json",
            "SHA256SUMS",
            *(f"programs/{name}" for name in PROGRAMS),
        }
        assert json.loads(archive.read("build-list.json")) == store.list
        assert set(archive.read("SHA256SUMS").decode().splitlines()) == {
            f"{sha(data)}  programs/{name}" for name, data in PROGRAMS.items()
        }
        assert {name: archive.read(f"programs/{name}") for name in PROGRAMS} == PROGRAMS


@pytest.mark.parametrize(
    ("route", "field", "value"),
    [
        ("run", "workflow", "trial.yml"),
        ("run", "workflow", "night.yml"),
        ("run", "workflow", "build-clients.yml"),
        ("run", "event", "push"),
        ("run", "branch", "feature/other"),
        ("run", "repository", "example/fork"),
        ("job", "role", "test"),
    ],
)
def test_write_requires_an_authorized_build_job(store, route, field, value):
    store.page([])
    path = "/runs/20" + ("/attempts/1/jobs/22" if route == "job" else "")
    store.host.answers[path][1][field] = value
    store.skip()


@pytest.mark.parametrize("check", [None, *CHECKS])
def test_write_requires_all_four_checks(store, check):
    store.page([])
    if check is None:
        store.skip(checks=None)
    else:
        store.checks.write_text(json.dumps(CHECKS | {check: False}), encoding="utf-8")
        store.skip()


@pytest.mark.parametrize(
    "options",
    [{"origin": None}, {"origin": "reused"}, {"compiled-at": NOW - LIFE}],
    ids=["unknown-origin", "copy", "expired-compile"],
)
def test_write_does_not_store_copied_or_old_programs(store, options):
    store.page([])
    store.skip(**options)


@pytest.mark.parametrize("live", [29, 30])
def test_write_counts_only_live_entries_of_its_target_across_pages(store, live):
    entries = [
        store.record | {"name": f"built-linux-x64-{sha(str(index).encode())}", "id": 40 + index}
        for index in range(live)
    ]
    store.page(entries[:15], next_page=2)
    store.page(
        [
            *entries[15:],
            store.record | {"name": "built-linux-x64-" + "a" * 64, "expired": True, "id": 80},
            store.record | {"name": "built-linux-arm64-" + "b" * 64, "id": 81},
        ],
        page=2,
    )
    if live == 30:
        store.skip()
    else:
        assert store.call("write")["decision"] == "stored"
        assert list(store.host.uploads) == [store.name]


def test_interrupted_upload_can_be_retried_without_storing_a_partial_entry(store):
    store.page([])
    store.host.fail_transfer = True
    store.skip()
    store.host.fail_transfer = False
    assert store.call("write")["decision"] == "stored"
    assert list(store.host.uploads) == [store.name]


def test_two_writers_racing_for_the_same_name_store_only_one_copy(store):
    store.page([])
    store.host.hold_run = "20"
    with subprocess.Popen(
        store.args("write"),
        env=store.env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    ) as first:
        try:
            assert store.host.upload_waiting.wait(3), "first writer did not reach publication"
            assert store.call("write", run=21)["decision"] == "stored"
        finally:
            store.host.release_upload.set()
        stdout, stderr = first.communicate(timeout=10)
        assert store.result(first.returncode, stdout, stderr)["decision"] == "skip"
    assert list(store.host.uploads) == [store.name]
    assert store.host.uploads[store.name][:3] == ("21", "1", "22")
