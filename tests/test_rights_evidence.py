"""K6 command tests using short-lived credentials and a loopback-only service."""

import ast
import base64
import ipaddress
import json
import os
import shutil
import socket
import subprocess
import sys
import threading
from contextlib import closing, contextmanager, suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/rights_evidence.py"
FIXTURES = Path(__file__).parent / "fixtures/rights_evidence"
NOW = "2030-01-03T00:00:00+00:00"
FRESH = "2030-01-02T00:00:00+00:00"
STALE = "2030-01-01T23:59:59+00:00"
SECRET = "disposable-passphrase"
PRIVATE = "private-fixture-diagnostic"
SETTINGS = "a" * 64
TARGET = "example/product"
ARTIFACT = "rights-try-7-2"
IDENTITY = "fixture-publisher"
SLOW_DISK = 60  # one flush to the disk of a busy build host was seen to take 6 seconds

# Each answer has independently required facts, including the exact resource under test.
# fmt: off
NT = {
    "draft-notes-other-creator": {"own_draft_edit": True},
    "create-version-tag": {"tag": "v1.2.3", "head": "b" * 40, "actor_allowed": True},
    "publish-release-promote": {"draft": 17, "head": "b" * 40, "digests_match": True},
    "publish-release-direct": {"tag": "v1.2.3", "tag_available": True, "write": True, "latest": False},
    "publish-version-gb10": {"package": "engine-one", "hash_put_verified": True},
    "publish-version-hip": {"package": "engine-two", "hash_put_verified": True},
    "store-provenance": {"permissions": True, "subject_matches": True, "claims_match": True, "attestation": True},
    "tap-formula-write": {"write": True, "formula_sha": "b" * 40},
    "bucket-manifest-write": {"tree": "b" * 40, "write": True},
    "open-vsx-publish": {"namespace": "fixture", "publisher": True},
    "vs-marketplace-publish": {"publisher": "fixture", "marketplace_manage": True},
    "winget-fork-write": {"parent": "example/upstream", "branch": "main", "push": True},
    "winget-upstream-request": {"upstream_access": True, "prior_submission": 24},
    "jetbrains-publish": {"plugin": "sample.extension", "uploader": True},
    "apple-notary-submit": {"history_authenticated": True, "accepted_submission": True},
    "pages-environment": {"ref": "refs/heads/docs", "approval_policy_matches": True},
    "dispatch-docs": {"workflow": "docs.yml", "main_dispatchable": True},
    "pages-identity": {"environment_policy_matches": True, "prior_deployment": 17},
    "deploy-pages": {"build_type": "workflow", "prior_deployment": 17, "policy_matches": True},
    "start-release": {"workflow": "release.yml", "main_dispatchable": True},
    "resign-store-provenance": {"release": 17, "assets_match": True, "attestation": True},
    "resign-replace-assets": {"release": 17, "assets_match": True, "attestation": True},
    "cache-save": {"trusted_entry_restored": True},
}
# fmt: on

AUTH = {
    "artifact": "ACTIONS_RUNTIME_TOKEN",
    "tap-formula-write": "HOMEBREW_TAP_TOKEN",
    "bucket-manifest-write": "SCOOP_BUCKET_TOKEN",
    "open-vsx-publish": "OVSX_PAT",
    "vs-marketplace-publish": "VSCE_PAT",
    "winget-fork-write": "WINGET_TOKEN",
    "winget-upstream-request": "WINGET_TOKEN",
    "jetbrains-publish": "JETBRAINS_MARKETPLACE_TOKEN",
    "apple-notary-submit": "APPLE_API_KEY_P8",
}
SSH_ROWS = {
    "sign-release-checksums": ["ragon-release"],
    "resign-release-sources": ["ragon-release", "ragon-release-digest"],
}
LOCAL = {
    "jetbrains-chain": ("jetbrains", "JETBRAINS_CERTIFICATE_CHAIN"),
    "jetbrains-key": ("jetbrains", "JETBRAINS_PRIVATE_KEY"),
    "jetbrains-password": ("jetbrains", "JETBRAINS_PRIVATE_KEY_PASSWORD"),
    "apple-identity": ("apple", "APPLE_DEVELOPER_ID_P12"),
    "apple-password": ("apple", "APPLE_DEVELOPER_ID_P12_PASSWORD"),
    "apple-team": ("apple", "APPLE_TEAM_ID"),
    "windows-certificate": ("windows", "WINDOWS_SIGNING_PFX"),
    "windows-password": ("windows", "WINDOWS_SIGNING_PASSWORD"),
}


@pytest.fixture(scope="module")
def keys(tmp_path_factory):
    """Generate two independent identities and real encrypted fixture keys."""
    folder = tmp_path_factory.mktemp("identities")
    env = {"PATH": os.defpath, "PASSWORD": SECRET}
    for identity in ("alpha", "beta"):

        def generate(*args):
            subprocess.run(args, cwd=folder, env=env, check=True, capture_output=True, timeout=8)

        generate("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", identity, "-f", identity)
        cert, pem, archive = identity + ".crt", identity + ".pem", identity + ".p12"
        subject = f"/CN=Fixture/OU={identity}"
        # fmt: off
        generate(
            "openssl", "req", "-new", "-x509", "-newkey", "ec",
            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-days", "1",
            "-subj", subject, "-passout", "env:PASSWORD", "-keyout", pem, "-out", cert,
        )
        generate(
            "openssl", "pkcs12", "-export", "-inkey", pem, "-in", cert,
            "-passin", "env:PASSWORD", "-passout", "env:PASSWORD", "-out", archive,
        )
        # fmt: on
    return folder


def send(stream, answer, drip):
    """Write an answer at once, or in parts that each come well before a socket gives up."""
    raw = answer if isinstance(answer, bytes) else json.dumps(answer).encode()
    size = len(raw) // 8 + 1 if drip else max(1, len(raw))
    for start in range(0, len(raw), size):
        with suppress(OSError):
            stream.write(raw[start : start + size])
        if drip:
            threading.Event().wait(0.3)


@pytest.fixture
def lab(tmp_path, keys):
    """Supply raw facts and sanitized inputs while recording actual external calls."""
    answers, calls = {}, []

    class Service(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def respond(self):
            row = self.path.removeprefix("/")
            right = row.removeprefix("who/")  # the control read of a right uses the token of it
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            calls.append((self.command, row, body, {k.lower(): v for k, v in self.headers.items()}))
            if hold := answers.get("hold"):
                hold[0].set()
                hold[1].wait(SLOW_DISK)
            if row == "artifact" and (tmp_path / "trace").exists():
                answers[row] = (409, {"message": PRIVATE})
            expected_method = "POST" if row == "artifact" else "GET"
            token = "fixture-" + AUTH.get(right, "GITHUB_TOKEN")
            if (
                self.command != expected_method
                or self.headers.get("Authorization") != "Bearer " + token
            ):
                status, answer = 405, {"message": PRIVATE}
            else:
                status, answer = answers.get(row, (404, {"message": PRIVATE}))
            self.send_response(status)
            if status == 307:
                self.send_header("Location", "https://outside.invalid/sink")
            self.end_headers()
            send(self.wfile, answer, row in answers.get("drip", ()))

        def __getattr__(self, name):
            if name.startswith("do_"):
                return self.respond
            raise AttributeError(name)

    host = str(ipaddress.IPv4Address(0x7F000001))
    with ThreadingHTTPServer((host, 0), Service) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        folder = tmp_path / "scratch"
        folder.mkdir(mode=0o700)
        tools = tmp_path / "tools"
        tools.mkdir()
        for name in ("ssh-keygen", "fixture-signer"):
            tool = tools / name
            tool.write_text(f"#!{sys.executable}\n" + (FIXTURES / "tool.py").read_text())
            tool.chmod(0o700)
        key = (keys / "alpha").read_text()
        cert = (keys / "alpha.crt").read_text()
        archive = base64.b64encode((keys / "alpha.p12").read_bytes()).decode()
        env = {
            "PATH": str(tools),
            "HOME": str(tmp_path),
            "TMPDIR": str(folder),
            "PYTHONPATH": str(FIXTURES),
            "PYTHONDONTWRITEBYTECODE": "1",
            "TEST_SSH": shutil.which("ssh-keygen"),
            "TEST_OPENSSL": shutil.which("openssl"),
            "TEST_TRACE": str(tmp_path / "trace"),
            "TEST_EGRESS": str(tmp_path / "egress"),
            "TEST_HOST": host,
            "TEST_PORT": str(server.server_port),
            "TEST_PLATFORM": "linux",
            "RELEASE_SIGNING_KEY": key,
            "JETBRAINS_PRIVATE_KEY": (keys / "alpha.pem").read_text(),
            "JETBRAINS_CERTIFICATE_CHAIN": cert,
            "JETBRAINS_PRIVATE_KEY_PASSWORD": SECRET,
            "APPLE_DEVELOPER_ID_P12": archive,
            "APPLE_DEVELOPER_ID_P12_PASSWORD": SECRET,
            "APPLE_TEAM_ID": "alpha",
            "WINDOWS_SIGNING_PFX": archive,
            "WINDOWS_SIGNING_PASSWORD": SECRET,
            **{name: "fixture-" + name for name in {"GITHUB_TOKEN", *AUTH.values()}},
        }
        try:
            yield tmp_path, keys, env, f"http://{host}:{server.server_port}", answers, calls
        finally:
            server.shutdown()
            thread.join(timeout=3)


def inputs(lab, *rows, run="7", promotion=False, clock=True, control=False):
    """Serialize only public inputs, then invoke the command as a subprocess."""

    def who(row):
        return {"path": "/who/" + row, "field": "login", "expected": IDENTITY}

    tmp, keys, env, url, _, _ = lab
    planned = []
    for row in rows:
        spec = {"id": row, "target": TARGET, "environment": "release"}
        if row in SSH_ROWS:
            spec.update(
                probe="ssh",
                namespaces=SSH_ROWS[row],
                trust=str(keys / "alpha.pub"),
                credential="RELEASE_SIGNING_KEY",
            )
        elif row in LOCAL:
            probe, credential = LOCAL[row]
            spec.update(
                probe=probe,
                credential=credential,
                trust=str(keys / "alpha.crt"),
                tool="fixture-signer",
            )
        else:
            spec.update(
                probe="nt",
                url=f"{url}/{row}",
                expected=NT[row],
                credential=AUTH.get(row, "GITHUB_TOKEN"),
                not_tried="accept",
            )
            if control:
                spec["control"] = who(row)
        planned.append(spec)
    plan = {
        "line": "stable",
        "settings_digest": SETTINGS,
        "run": run,
        "attempt": "2",
        "rows": planned,
    }
    if promotion:
        plan["artifact_url"] = url + "/artifact"
        if control:
            plan["control"] = who("artifact")
    path, receipt = tmp / f"plan-{run}.json", tmp / f"receipt-{run}.json"
    path.write_text(json.dumps(plan))
    argv = [sys.executable, str(SCRIPT), "--plan", str(path), "--receipt", str(receipt)]
    argv += ["--scratch", str(tmp / "scratch")]
    if clock:
        argv += ["--now", NOW]
    return argv, env, receipt


def result(invocation, code):
    """Require the redacted receipt and its expected exit from the real command."""
    argv, env, receipt = invocation
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert SCRIPT.is_file(), "K6 command scripts/rights_evidence.py is absent at the pinned base"
    assert process.returncode == code
    record = json.loads(receipt.read_bytes())
    plan = json.loads(Path(argv[argv.index("--plan") + 1]).read_bytes())
    assert all(record[key] == plan[key] for key in ("line", "settings_digest", "run", "attempt"))
    private = process.stdout + process.stderr + receipt.read_bytes()
    for name in (
        "RELEASE_SIGNING_KEY",
        "JETBRAINS_PRIVATE_KEY",
        "GITHUB_TOKEN",
        "ACTIONS_RUNTIME_TOKEN",
    ):
        value = env.get(name, "")
        if any(line.encode() in private for line in value.splitlines() if line):
            pytest.fail("the CLI exposed a credential")
    for value in (SECRET, PRIVATE, *(env[name] for name in AUTH.values())):
        if value.encode() in private:
            pytest.fail("the CLI exposed private tool or service data")
    assert b"BEGIN SSH SIGNATURE" not in private
    assert not (Path(env["HOME"]) / "egress").exists()
    rows = {row["id"]: row for row in record["rows"]}
    assert len(rows) == len(record["rows"])
    return rows


def proof(lab, row, time=FRESH, **changes):
    """Give the server facts for this right, independent of the command's judgment."""
    lab[4][row] = (
        200,
        {
            "line": "stable",
            "settings_digest": SETTINGS,
            "time": time,
            "facts": NT[row],
            "message": PRIVATE,
            **changes,
        },
    )


def test_local_signature_and_untried_store_have_distinct_results(lab):
    local, store = "sign-release-checksums", "open-vsx-publish"
    proof(lab, store)
    rows = result(inputs(lab, local, store), 0)
    assert rows[local]["outcome"] == "green"
    assert rows[store]["outcome"] == "not-tried"
    assert rows[store]["evidence"] == {"time": FRESH, "checks": sorted(NT[store])}
    assert [call[:2] for call in lab[5]] == [("GET", store)]


@pytest.mark.parametrize("row", [*SSH_ROWS, *LOCAL])
@pytest.mark.parametrize("case", ["right", "wrong", "other-identity", "empty"])
def test_local_fixture(lab, row, case):
    _, keys, env, *_ = lab
    probe, credential = LOCAL.get(row, ("ssh", "RELEASE_SIGNING_KEY"))
    if case == "wrong":
        env[credential] = "incorrect"
    elif case == "empty":
        env[credential] = ""
    elif case == "other-identity":
        if probe == "ssh":
            env[credential] = (keys / "beta").read_text()
        elif row == "jetbrains-key":
            env[credential] = (keys / "beta.pem").read_text()
        elif probe == "jetbrains":
            env.update(
                JETBRAINS_CERTIFICATE_CHAIN=(keys / "beta.crt").read_text(),
                JETBRAINS_PRIVATE_KEY=(keys / "beta.pem").read_text(),
            )
        else:
            archive = base64.b64encode((keys / "beta.p12").read_bytes()).decode()
            env.update(
                APPLE_DEVELOPER_ID_P12=archive, WINDOWS_SIGNING_PFX=archive, APPLE_TEAM_ID="beta"
            )
    # No check of ours reads a platform's own signature format, so those rows are never green here.
    # A tool that fails to sign is no denial: only a valid signature by another key is.
    owed = (2, "missing", "native-check-owed")
    ssh = probe == "ssh"
    code, outcome, cause = {
        "right": (0, "green", "verified") if ssh else owed,
        "wrong": (2, "missing", "tool-failed") if ssh else owed,
        "other-identity": (1, "red", "denied") if ssh else owed,
        "empty": (2, "missing", "missing-input"),
    }[case]
    rows = result(inputs(lab, row, clock=case != "right"), code)
    assert (rows[row]["outcome"], rows[row]["cause"]) == (outcome, cause)
    trace = Path(env["TEST_TRACE"])
    if case == "right":
        # The signer is asked to sign and is never asked whether it signed well.
        labels = [line.split()[0] for line in trace.read_text().splitlines()] if ssh else []
        assert labels == [f"sign:{kind}" for kind in SSH_ROWS.get(row, [])]
    if not ssh:
        assert not trace.exists(), "Linux started a tool whose word proves nothing"
    assert not lab[5]
    assert not list((lab[0] / "scratch").iterdir())


@pytest.mark.parametrize("row", [row for row in NT if row != "apple-notary-submit"])
@pytest.mark.parametrize("case", ["fresh", "missing", "stale", "wrong-fact"])
def test_lesser_evidence(lab, row, case):
    facts = {} if case == "missing" else dict(NT[row])
    if case == "wrong-fact":
        field, value = next(iter(facts.items()))
        facts[field] = {bool: False, int: 999, str: "different"}[type(value)]
    proof(lab, row, STALE if case == "stale" else FRESH, facts=facts)
    out, cause, code = {
        "fresh": ("not-tried", "lesser-evidence", 0),
        "missing": ("missing", "missing-evidence", 2),
        "stale": ("missing", "stale-evidence", 2),
        "wrong-fact": ("missing", "evidence-differs", 2),
    }[case]
    answer = result(inputs(lab, row), code)[row]
    assert (answer["outcome"], answer["cause"]) == (out, cause)
    if case == "fresh":
        assert answer["evidence"] == {"time": FRESH, "checks": sorted(NT[row])}
    assert [call[:3] for call in lab[5]] == [("GET", row, b"")]


def test_fresh_nt_can_stop(lab):
    row = "open-vsx-publish"
    proof(lab, row)
    invocation = inputs(lab, row)
    path = Path(invocation[0][3])
    plan = json.loads(path.read_bytes())
    plan["rows"][0]["not_tried"] = "stop"
    path.write_text(json.dumps(plan))
    assert result(invocation, 1)[row]["outcome"] == "not-tried"


@pytest.mark.parametrize("status", [307, 403, 404, 503])
def test_unanswered_read_stays_unknown_and_cannot_redirect(lab, status):
    row = "open-vsx-publish"
    lab[4][row] = (status, {"message": PRIVATE})
    assert result(inputs(lab, row), 2)[row]["cause"] == "unavailable"
    assert 1 <= len(lab[5]) <= 2
    assert all(call[:3] == ("GET", row, b"") for call in lab[5])


def test_invalid_arguments_stop_before_any_probe(lab):
    """Unknown arguments must fail without using an available secret."""
    argv, env, receipt = inputs(lab, "sign-release-checksums")
    process = subprocess.run(
        [*argv, "--unexpected"], env=env, capture_output=True, timeout=8, check=False
    )
    assert SCRIPT.is_file(), "K6 command scripts/rights_evidence.py is absent at the pinned base"
    assert process.returncode == 2 and not receipt.exists()
    assert not Path(env["TEST_TRACE"]).exists() and not lab[5]


def test_first_run_without_history_passes(lab):
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    local = "sign-release-checksums"
    rows = result(inputs(lab, local, promotion=True), 0)
    assert rows["artifact"]["outcome"] == rows[local]["outcome"] == "green"
    [(method, path, body, headers)] = lab[5]
    assert (method, path) == ("POST", "artifact")
    assert headers["x-artifact-name"] == ARTIFACT
    assert headers["x-retention-days"] == "1"
    assert body == b"release-rights fixture\n"


def test_upload_try_refused_stops_before_signing(lab):
    lab[4]["artifact"] = (403, {"code": "insufficient_scope", "message": PRIVATE})
    lab[4]["who/artifact"] = (200, {"login": IDENTITY})
    rows = result(inputs(lab, "sign-release-checksums", promotion=True, control=True), 1)
    assert rows["artifact"]["outcome"] == "red"
    assert [call[:2] for call in lab[5]] == [("POST", "artifact"), ("GET", "who/artifact")]
    assert not Path(lab[2]["TEST_TRACE"]).exists()


def test_tool_prints_key(lab):
    lab[2]["TEST_NOISY"] = "1"
    row = "sign-release-checksums"
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "tool-failed")
    assert Path(lab[2]["TEST_TRACE"]).is_file()
    assert not list((lab[0] / "scratch").iterdir())


@contextmanager
def paused_signer(lab):
    """Block at the fixture signature write without sleeping or sharing a PID."""
    argv, env, receipt = inputs(lab, "sign-release-checksums")
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(lab[0] / "pause"))
        listener.settimeout(8)
        listener.listen()
        process = subprocess.Popen(
            argv,
            env={**env, "TEST_PAUSE": listener.getsockname()},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            if not SCRIPT.is_file():
                assert process.wait(timeout=8) != 0
                pytest.fail("K6 command scripts/rights_evidence.py is absent at the pinned base")
            with closing(listener.accept()[0]) as control:
                control.settimeout(5)
                assert control.recv(1) == b"!"
                yield process, control, receipt
        finally:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=8)


def test_interrupted_write_can_be_retried(lab):
    row = "sign-release-checksums"
    with paused_signer(lab) as (process, control, receipt):
        process.terminate()
        control.shutdown(socket.SHUT_WR)
        assert process.wait(timeout=8) != 0
        assert not receipt.exists()
        assert not list((lab[0] / "scratch").iterdir())
    assert result(inputs(lab, row), 0)[row]["outcome"] == "green"
    assert not list((lab[0] / "scratch").iterdir())


def test_two_runs_keep_distinct_scratch_and_receipts(lab):
    row = "sign-release-checksums"
    with paused_signer(lab) as (first, control, receipt):
        assert result(inputs(lab, row, run="8"), 0)[row]["outcome"] == "green"
        assert not receipt.exists()
        control.shutdown(socket.SHUT_WR)
        assert first.wait(timeout=8) == 0
        assert json.loads(receipt.read_bytes())["run"] == "7"
    paths = [
        line.split()[1]
        for line in Path(lab[2]["TEST_TRACE"]).read_text().splitlines()
        if line.startswith("sign:")
    ]
    assert len(set(paths)) == 2
    assert not list((lab[0] / "scratch").iterdir())


@pytest.mark.skipif(
    getattr(os, "geteuid", lambda: 0)() == 0, reason="root bypasses directory write permissions"
)
def test_cleanup_failure_cannot_leave_green(lab):
    row = "sign-release-checksums"
    lab[2]["TEST_LOCK"] = "1"
    try:
        assert result(inputs(lab, row), 2)[row]["cause"] == "cleanup-failed"
        assert list((lab[0] / "scratch").iterdir())
    finally:
        for key in (lab[0] / "scratch").glob("*/*/key"):
            key.parent.chmod(0o700)


@pytest.mark.parametrize(
    "native",
    [
        "macOS: sign an inert program from a throwaway keychain; codesign --verify --strict, team",
        "Windows: sign an inert program from a throwaway store; signtool verify /pa, chain",
        "JetBrains client: sign a zip; verify it with the client against the approved chain",
    ],
)
def test_native_signing_integration(native):
    pytest.skip(f"owed on a native runner with an approved disposable identity: {native}")


def wait_until_gone(lab):
    """Wait, for at most 5 seconds, until nothing of the last traced tool is left."""
    group = int(Path(lab[2]["TEST_TRACE"]).read_text().split()[-1])
    for _ in range(500):
        try:
            os.killpg(group, 0)
        except ProcessLookupError:
            return
        threading.Event().wait(0.01)
    pytest.fail("the tool did not end")


def install(lab, body):
    """Replace the signing tool by one written for a single hostile case."""
    tool = lab[0] / "tools/ssh-keygen"
    tool.write_text(f"#!{sys.executable}\n" + body)


def change_plan(invocation, **fields):
    """Change the first row, or the plan itself where the row has no such field."""
    path = Path(invocation[0][3])
    plan = json.loads(path.read_bytes())
    for name, value in fields.items():
        (plan["rows"][0] if name in plan["rows"][0] else plan)[name] = value
    path.write_text(json.dumps(plan))
    return invocation


def test_tool_that_never_ends_is_ended_with_its_children(lab):
    """The socket closes only when the tool and the process it started are both gone."""
    install(
        lab,
        """import os, socket
control = socket.socket(socket.AF_UNIX)
control.connect(os.environ["TEST_PAUSE"])
os.fork()
control.sendall(b"!")
control.recv(1)
""",
    )
    row = "sign-release-checksums"
    with socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(lab[0] / "pause"))
        listener.listen()
        lab[2]["TEST_PAUSE"] = listener.getsockname()
        argv, env, receipt = inputs(lab, row)
        answer = result(([*argv, "--tool-timeout", "1"], env, receipt), 2)[row]
        assert (answer["outcome"], answer["cause"]) == ("missing", "tool-failed")
        listener.settimeout(5)
        with closing(listener.accept()[0]) as control:
            control.settimeout(5)
            assert control.recv(8) == b"!!"
            assert control.recv(1) == b""
    assert not list((lab[0] / "scratch").iterdir())


def test_tool_writes_key_beside_signature(lab):
    """The tool sees one private key file, no key variable, and leaves no copy behind."""
    install(
        lab,
        """import os, pathlib, shutil, sys
args = sys.argv[1:]
mode = args[args.index("-Y") + 1]
if mode == "sign":
    key = pathlib.Path(args[args.index("-f") + 1])
    text = key.read_text()
    print(text, flush=True)
    print(text, file=sys.stderr, flush=True)
    for folder in (key.parent, key.parent.parent, pathlib.Path(os.environ["HOME"])):
        (folder / ("copy-" + folder.name)).write_text(text)
    modes = [oct(path.stat().st_mode & 0o777) for path in (key, key.parent, key.parent.parent)]
    seen = any(len(v) > 8 and (v in text or text.strip() in v) for v in os.environ.values())
    pathlib.Path(os.environ["TEST_TRACE"]).write_text(f"{modes} {seen}")
os.execv(os.environ["TEST_SSH"], ["ssh-keygen", *args])
""",
    )
    row = "sign-release-checksums"
    assert result(inputs(lab, row), 0)[row]["outcome"] == "green"
    assert Path(lab[2]["TEST_TRACE"]).read_text() == "['0o600', '0o700', '0o700'] False"
    assert not list((lab[0] / "scratch").iterdir())
    assert not list(lab[0].glob("copy-*"))


@pytest.mark.skipif(
    getattr(os, "geteuid", lambda: 0)() == 0, reason="root bypasses directory write permissions"
)
def test_unwritable_receipt_folder_stops_before_the_upload(lab):
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    argv, env, _ = inputs(lab, "sign-release-checksums", promotion=True)
    closed = lab[0] / "closed"
    closed.mkdir(mode=0o500)
    argv[argv.index("--receipt") + 1] = str(closed / "receipt.json")
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2
    assert not lab[5] and not Path(env["TEST_TRACE"]).exists()
    assert not list(closed.iterdir()) and not list((lab[0] / "scratch").iterdir())


def test_hard_stop_is_cleaned_by_the_next_run_but_nothing_else(lab):
    row, scratch = "sign-release-checksums", lab[0] / "scratch"
    with paused_signer(lab) as (process, control, _):
        process.kill()
        process.wait(timeout=8)
        control.shutdown(socket.SHUT_WR)
        assert control.recv(1) == b""
    wait_until_gone(lab)
    [left] = scratch.iterdir()
    assert list(left.glob("*/key"))
    next(left.glob("*/key")).parent.chmod(0o500)
    strangers = [scratch / "rights-evidence-unmarked", scratch / "rights-evidence-copied"]
    for folder in strangers:
        folder.mkdir()
    (strangers[1] / "owner").write_bytes((left / "owner").read_bytes())
    (scratch / "rights-evidence-link").symlink_to(strangers[1])
    assert result(inputs(lab, row), 0)[row]["outcome"] == "green"
    assert {path.name for path in scratch.iterdir()} == {
        "rights-evidence-unmarked",
        "rights-evidence-copied",
        "rights-evidence-link",
    }


@pytest.mark.parametrize("control", [False, True])
@pytest.mark.parametrize("encoded", [True, False])
def test_private_key_in_a_token_slot_is_not_sent(lab, encoded, control):
    row, raw = "open-vsx-publish", (lab[1] / "alpha").read_bytes()
    proof(lab, row)
    lab[2]["OVSX_PAT"] = base64.b64encode(raw).decode() if encoded else raw.decode()
    answer = result(inputs(lab, row, control=control), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "missing-input")
    assert not lab[5]


def test_password_of_an_unlocked_key_was_not_tried(lab):
    _, keys, env, *_ = lab
    env["JETBRAINS_PRIVATE_KEY"] = subprocess.run(
        ["openssl", "pkey", "-in", keys / "alpha.pem", "-passin", "pass:" + SECRET],
        capture_output=True,
        check=True,
        timeout=8,
        text=True,
    ).stdout
    rows = result(inputs(lab, "jetbrains-key", "jetbrains-password"), 2)
    assert {row["outcome"] for row in rows.values()} == {"missing"}
    assert rows["jetbrains-key"]["cause"] == "native-check-owed"
    assert rows["jetbrains-password"]["cause"] == "missing-evidence"


@pytest.mark.parametrize(
    "change",
    [
        {"line": "other"},
        {"settings_digest": "b" * 64},
        {"time": "2030-01-03T00:00:01+00:00"},
        {"time": "2030-01-02T00:00:00"},
        {"facts": {"namespace": "fixture"}},
    ],
)
def test_proof_that_is_not_ours_is_missing(lab, change):
    row = "open-vsx-publish"
    proof(lab, row, **change)
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "missing-evidence")


@pytest.mark.parametrize(
    ("row", "fact", "value"),
    [
        ("open-vsx-publish", "publisher", 1),
        ("open-vsx-publish", "publisher", "true"),
        ("open-vsx-publish", "namespace", ["fixture"]),
        ("deploy-pages", "prior_deployment", True),
        ("deploy-pages", "prior_deployment", 17.0),
    ],
)
def test_a_fact_of_the_wrong_type_is_missing(lab, row, fact, value):
    proof(lab, row, facts={**NT[row], fact: value})
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "missing-evidence")


def test_a_clear_contradiction_is_named_beside_a_wrong_type(lab):
    """It stops the release as before, but no fact of an answer is a denial by the service."""
    row = "open-vsx-publish"
    proof(lab, row, facts={"namespace": 5, "publisher": False})
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "evidence-differs")


@pytest.mark.parametrize(
    "answer", [(503, {}), (201, {"id": 29, "name": "other"}), (201, {"id": True, "name": ARTIFACT})]
)
def test_unclear_upload_is_not_repeated_and_signs_nothing(lab, answer):
    lab[4]["artifact"] = answer
    rows = result(inputs(lab, "sign-release-checksums", promotion=True), 2)
    assert {row["outcome"] for row in rows.values()} == {"missing"}
    assert [call[0] for call in lab[5]] == ["POST"]
    assert not Path(lab[2]["TEST_TRACE"]).exists()


@pytest.mark.parametrize(
    "change",
    [
        {"url": "https://service.invalid/"},
        {"url": "http://service.invalid/"},
        {"credential": "RELEASE_SIGNING_KEY"},
        {"expected": {}},
        {"extra": 1},
        {"run": "7\n"},
    ],
)
def test_bad_plan_sends_nothing_and_writes_no_receipt(lab, change):
    """A fixed clock with a real service is one of the refused plans."""
    invocation = change_plan(inputs(lab, "open-vsx-publish"), **change)
    argv, env, receipt = invocation
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and not receipt.exists()
    assert not lab[5] and not (lab[0] / "egress").exists()


@pytest.mark.skipif(
    getattr(os, "geteuid", lambda: 0)() == 0, reason="root bypasses directory write permissions"
)
def test_folder_that_cannot_be_removed_holds_no_key(lab):
    lab[2]["TEST_LOCK"] = "1"
    row, scratch = "sign-release-checksums", lab[0] / "scratch"
    result(inputs(lab, row), 2)
    [key] = scratch.glob("*/*/key")
    try:
        assert key.read_bytes() == b""
    finally:
        key.parent.chmod(0o700)


HOSTILE = """import os, pathlib, subprocess, sys
args = sys.argv[1:]
mode = args[args.index("-Y") + 1] if "-Y" in args else args[0]
target = pathlib.Path(args[-1] + ".sig" if "-Y" in args else args[-1])
if mode == "sign":
    {sign}
elif {honest}:
    os.execv(os.environ["TEST_SSH"], ["ssh-keygen", *args])
"""


@pytest.mark.parametrize(
    ("row", "sign", "honest"),
    [
        ("sign-release-checksums", "target.write_text('any file')", False),
        ("windows-certificate", "target.write_text('any file')", False),
        ("apple-identity", "target.write_text('any file')", False),
        ("jetbrains-key", "target.write_text('any file')", False),
        # An older signature, made with the right key over the bytes that never changed.
        ("sign-release-checksums", "target.write_bytes(pathlib.Path('{old}').read_bytes())", True),
        # A right signature over bytes that the tool put in place of ours.
        (
            "sign-release-checksums",
            "pathlib.Path(args[-1]).write_text('other');"
            " sys.exit(subprocess.call([os.environ['TEST_SSH'], *args]))",
            True,
        ),
        # A right signature over our bytes, for another use.
        (
            "sign-release-checksums",
            "args[args.index('-n') + 1] = 'other';"
            " sys.exit(subprocess.call([os.environ['TEST_SSH'], *args]))",
            False,
        ),
    ],
)
def test_word_of_the_signer_is_no_proof(lab, row, sign, honest):
    lab[2]["TEST_PLATFORM"] = "darwin"  # the only kind of host that starts a platform's tool
    old = lab[0] / "old"
    old.write_bytes(b"release-rights fixture\n")
    subprocess.run(
        ["ssh-keygen", "-q", "-Y", "sign", "-f", lab[1] / "alpha", "-n", "ragon-release", old],
        check=True,
        capture_output=True,
        timeout=8,
    )
    body = HOSTILE.format(sign=sign.replace("{old}", f"{old}.sig"), honest=honest)
    install(lab, body)
    shutil.copy(lab[0] / "tools/ssh-keygen", lab[0] / "tools/fixture-signer")
    assert result(inputs(lab, row), 2)[row]["outcome"] == "missing"


@pytest.mark.parametrize("row", ["sign-release-checksums", "windows-certificate"])
@pytest.mark.parametrize("sign", ["pass", "target.write_text('')", "target.mkdir()"])
def test_signer_without_a_signature_is_missing(lab, row, sign):
    lab[2]["TEST_PLATFORM"] = "darwin"
    install(lab, HOSTILE.format(sign=sign, honest=False))
    shutil.copy(lab[0] / "tools/ssh-keygen", lab[0] / "tools/fixture-signer")
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "unavailable")


def second_call(lab):
    """Repeat the same run and attempt with a scratch folder and a receipt of its own."""
    argv, env, _ = inputs(lab, "sign-release-checksums", promotion=True)
    other, receipt = lab[0] / "scratch-2", lab[0] / "receipt-again.json"
    other.mkdir(mode=0o700)
    argv[argv.index("--scratch") + 1] = str(other)
    argv[argv.index("--receipt") + 1] = str(receipt)
    return argv, env, receipt


@pytest.mark.parametrize(
    ("answer", "code"),
    [((503, {}), 2), ((403, {"code": "insufficient_scope"}), 1), ((201, {"id": 29}), 2)],
)
def test_one_attempt_uploads_once(lab, answer, code):
    lab[4]["artifact"] = answer
    lab[4]["who/artifact"] = (200, {"login": IDENTITY})
    result(inputs(lab, "sign-release-checksums", promotion=True, control=True), code)
    asked = [("GET", "who/artifact")] if code == 1 else []
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    rows = result(second_call(lab), 2)
    assert rows["artifact"]["cause"] == "already-attempted"
    assert [call[:2] for call in lab[5]] == [("POST", "artifact"), *asked]
    assert not Path(lab[2]["TEST_TRACE"]).exists()


@pytest.mark.parametrize("ending", ["running", "terminate", "kill"])
def test_upload_without_an_answer_is_not_repeated(lab, ending):
    """The service has the request, and the first call is stopped before it hears so."""
    arrived, answer = lab[4]["hold"] = threading.Event(), threading.Event()
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    argv, env, receipt = inputs(lab, "sign-release-checksums", promotion=True)
    with subprocess.Popen(
        argv, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    ) as first:
        try:
            assert arrived.wait(SLOW_DISK)
            if ending != "running":
                getattr(first, ending)()
                assert first.wait(SLOW_DISK) != 0
                assert not receipt.exists()
                answer.set()
            assert result(second_call(lab), 2)["artifact"]["cause"] == "already-attempted"
        finally:
            answer.set()
        assert first.wait(SLOW_DISK) == 0 or ending != "running"
    assert [call[:2] for call in lab[5]] == [("POST", "artifact")]


def test_upload_that_cannot_be_recorded_is_not_sent(lab):
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    (lab[0] / ".local").write_text("")
    rows = result(inputs(lab, "sign-release-checksums", promotion=True), 2)
    assert rows["artifact"]["outcome"] == "missing"
    assert not lab[5]


def at(invocation, time, name):
    """Give the same plan another time and a receipt of its own."""
    argv, env, receipt = invocation
    receipt = receipt.with_name(name)
    argv = [*argv]
    argv[argv.index("--now") + 1] = time
    argv[argv.index("--receipt") + 1] = str(receipt)
    return argv, env, receipt


@pytest.mark.parametrize("answered", [True, False])
def test_clock_set_back_does_not_renew_a_proof(lab, answered):
    row = "open-vsx-publish"
    proof(lab, row)
    good = lab[4][row]
    if not answered:
        lab[4][row] = (503, {})
    lab[4]["who/" + row] = (200, {"login": IDENTITY})
    invocation = inputs(lab, row, control=True)
    later = at(invocation, "2030-01-03T00:00:01+00:00", "later.json")
    assert result(later, 2)[row]["cause"] == ("stale-evidence" if answered else "unavailable")
    lab[4][row] = good
    assert result(invocation, 2)[row]["cause"] == "clock-set-back"
    lab[4][row] = (403, {"code": "insufficient_scope"})
    assert result(at(invocation, NOW, "denied.json"), 1)[row]["outcome"] == "red"


def test_unreadable_time_mark_is_missing(lab):
    row, state = "open-vsx-publish", lab[0] / ".local/state/release-rights"
    proof(lab, row)
    state.mkdir(mode=0o700, parents=True)
    (state / "clock-fixed").write_text("no time")
    assert result(inputs(lab, row), 2)[row]["outcome"] == "missing"


@pytest.mark.parametrize(
    "raw",
    [
        b'{"code": "unknown", "code": "insufficient_scope"}',
        b'{"errors": [], "errors": [{"code": "DENIED"}]}',
    ],
)
def test_refusal_with_a_repeated_key_is_no_refusal(lab, raw):
    row = "open-vsx-publish"
    lab[4][row] = (403, raw)
    assert result(inputs(lab, row), 2)[row]["cause"] == "unavailable"


@pytest.mark.parametrize("upload", [True, False])
def test_answer_that_drips_has_one_deadline(lab, upload):
    """Each byte comes in time; the whole answer does not."""
    row = "sign-release-checksums" if upload else "open-vsx-publish"
    lab[4]["drip"] = {"artifact", row}
    lab[4]["artifact"] = (201, {"id": 29, "name": ARTIFACT})
    if not upload:
        proof(lab, row)
    argv, env, receipt = inputs(lab, row, promotion=upload)
    rows = result(([*argv, "--tool-timeout", "1"], env, receipt), 2)
    assert rows[row]["cause"] == "unavailable"
    assert len(lab[5]) == (1 if upload else 2)


@pytest.mark.parametrize(
    "credential",
    [
        "APPLE_API_KEY_P8",
        "APPLE_API_KEY_ID",
        "APPLE_API_ISSUER_ID",
        "ACTIONS_RUNTIME_TOKEN",
        "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
        "LATER_SLOT",
    ],
)
@pytest.mark.parametrize("control", [False, True])
def test_only_a_known_token_slot_is_sent(lab, credential, control):
    """The value looks like any token; the name of its slot alone keeps it here."""
    row = "apple-notary-submit"
    proof(lab, row)
    lab[2][credential] = "opaque-canary"
    invocation = change_plan(inputs(lab, row, control=control), credential=credential)
    answer = result(invocation, 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "no-adapter")
    assert not lab[5]
    assert b"opaque-canary" not in invocation[2].read_bytes()


def test_ssh_row_takes_only_the_release_key(lab):
    lab[2]["OTHER_KEY"] = lab[2]["RELEASE_SIGNING_KEY"]
    argv, env, receipt = change_plan(inputs(lab, "sign-release-checksums"), credential="OTHER_KEY")
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and not receipt.exists()
    assert not Path(env["TEST_TRACE"]).exists()


@pytest.mark.parametrize("row", ["sign-release-checksums", "windows-certificate"])
def test_tool_sees_no_variable_it_was_not_given(lab, row):
    lab[2]["TEST_PLATFORM"] = "darwin"
    lab[2]["PLAIN_NAME"] = "unrelated-canary"
    install(
        lab,
        """import os, pathlib
pathlib.Path(os.environ["TEST_TRACE"]).write_text(str("unrelated-canary" in os.environ.values()))
raise SystemExit(1)
""",
    )
    shutil.copy(lab[0] / "tools/ssh-keygen", lab[0] / "tools/fixture-signer")
    assert result(inputs(lab, row), 2)[row]["cause"] == "tool-failed"
    assert Path(lab[2]["TEST_TRACE"]).read_text() == "False"


def strangers_folder(lab):
    folder = lab[0] / "stranger"
    (folder / "deep").mkdir(parents=True)
    for path in (folder / "owner", folder / "keep", folder / "deep/keep"):
        path.write_text("not ours")
    return folder


def files(folder):
    return sorted(path.name for path in folder.rglob("*") if path.is_file())


@pytest.mark.parametrize("link", [True, False])
def test_clean_up_does_not_follow_a_swapped_folder(lab, link):
    stranger, moved = strangers_folder(lab), lab[0] / "moved"
    with paused_signer(lab) as (process, control, _):
        [ours] = (lab[0] / "scratch").iterdir()
        ours.rename(moved)
        if link:
            ours.symlink_to(stranger)
        else:
            ours.mkdir()
        control.shutdown(socket.SHUT_WR)
        assert process.wait(timeout=8) == 2
    assert files(stranger) == ["keep", "keep", "owner"]
    assert ours.is_dir(), "the folder of somebody else was removed"
    assert not files(moved)


def killed_run(lab):
    """Stop the command hard while its tool waits, then let the tool end."""
    with paused_signer(lab) as (process, control, _):
        process.kill()
        process.wait(timeout=8)
        control.shutdown(socket.SHUT_WR)
        control.recv(1)
    wait_until_gone(lab)
    [left] = (lab[0] / "scratch").iterdir()
    return left


def test_sweep_does_not_follow_a_folder_swapped_after_its_check(lab):
    """The swap comes at the moment the next run takes the lock of the leftover."""
    left, stranger = killed_run(lab), strangers_folder(lab)
    lab[2]["TEST_SWAP"] = f"{left}:{stranger}"
    argv, env, receipt = inputs(lab, "sign-release-checksums", run="8")
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and not receipt.exists()
    assert left.is_symlink(), "the swap did not happen"
    assert files(stranger) == ["keep", "keep", "owner"]


def test_copied_mark_gives_no_right_to_another_folder(lab):
    left = killed_run(lab)
    moved = left.rename(lab[0] / "moved")
    left.mkdir(mode=0o700)
    (left / "owner").write_bytes((moved / "owner").read_bytes())
    (left / "keep").write_text("not ours")
    row = "sign-release-checksums"
    assert result(inputs(lab, row, run="8"), 0)[row]["outcome"] == "green"
    assert files(left) == ["keep", "owner"]


@pytest.mark.parametrize("sign_of_life", ["lock", "note"])
def test_folder_of_a_living_tool_is_not_swept(lab, sign_of_life):
    """The tool outlives its command. The lock it holds, or the note of its group, is enough."""
    row, scratch = "sign-release-checksums", lab[0] / "scratch"
    if sign_of_life == "note":
        lab[2]["TEST_CLOSE"] = "1"
    with paused_signer(lab) as (process, control, _):
        process.kill()
        process.wait(timeout=8)
        [left] = scratch.iterdir()
        if sign_of_life == "lock":
            (left / "tool").unlink(missing_ok=True)
        assert result(inputs(lab, row, run="8"), 0)[row]["outcome"] == "green"
        assert list(left.glob("*/key")), "the folder of a living tool was swept"
        control.shutdown(socket.SHUT_WR)
        control.recv(1)
    # The second run was the last one traced; its tool is long gone. Ask for the first.
    trace = Path(lab[2]["TEST_TRACE"])
    trace.write_text(trace.read_text().splitlines()[0])
    wait_until_gone(lab)
    assert result(inputs(lab, row, run="9"), 0)[row]["outcome"] == "green"
    assert not list(scratch.iterdir())


@pytest.mark.parametrize("mode", [0o770, 0o707])
def test_scratch_that_others_can_change_is_refused(lab, mode):
    (lab[0] / "scratch").chmod(mode)
    argv, env, receipt = inputs(lab, "sign-release-checksums")
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and not receipt.exists()
    assert not Path(env["TEST_TRACE"]).exists()


def test_receipt_of_an_earlier_call_stays(lab):
    argv, env, receipt = inputs(lab, "sign-release-checksums")
    receipt.write_text("{}")
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and receipt.read_text() == "{}"
    assert not Path(env["TEST_TRACE"]).exists()


def test_two_calls_at_once_keep_the_first_receipt(lab):
    row = "sign-release-checksums"
    with paused_signer(lab) as (first, control, receipt):
        argv, env, _ = inputs(lab, row, run="8")
        argv[argv.index("--receipt") + 1] = str(receipt)
        assert result((argv, env, receipt), 0)[row]["outcome"] == "green"
        control.shutdown(socket.SHUT_WR)
        assert first.wait(timeout=8) == 2
    assert json.loads(receipt.read_bytes())["run"] == "8"
    assert not list(lab[0].glob("tmp*"))


DENIAL = (403, {"errors": [{"code": "DENIED"}]})


def refused(lab, kind, denial=DENIAL, who=None, drop=False):
    """Have a service refuse one right; give the plan, the row, and the two requests it may cost."""
    row = "tap-formula-write" if kind == "read" else "artifact"
    lab[4][row] = denial
    if who:
        lab[4]["who/" + row] = who
    rows = [row] if kind == "read" else ["sign-release-checksums"]
    plan = inputs(lab, *rows, promotion=kind == "upload", control=not drop)
    return plan, row, [("GET" if kind == "read" else "POST", row), ("GET", "who/" + row)]


KINDS = pytest.mark.parametrize("kind", ["read", "upload"])


@KINDS
def test_denial_without_a_control_in_the_plan_is_missing(lab, kind):
    """An older plan names no control. It is still read, and can never say denied."""
    plan, row, requests = refused(lab, kind, drop=True)
    answer = result(plan, 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "control-not-proven")
    assert b"denied" not in plan[2].read_bytes()
    assert [call[:2] for call in lab[5]] == requests[:1]


@KINDS
def test_denial_with_a_proven_control_is_denied(lab, kind):
    plan, row, requests = refused(lab, kind, who=(200, {"login": IDENTITY, "message": PRIVATE}))
    answer = result(plan, 1)[row]
    assert (answer["outcome"], answer["cause"]) == ("red", "denied")
    assert [call[:2] for call in lab[5]] == requests
    first, control = (call[3] for call in lab[5])
    assert control["authorization"] == first["authorization"] == "Bearer fixture-" + AUTH[row]
    assert lab[5][1][2] == b"" and "x-artifact-name" not in control
    assert IDENTITY.encode() not in plan[2].read_bytes()


@KINDS
@pytest.mark.parametrize(
    ("who", "cause"),
    [
        ((401, {"message": PRIVATE}), "credential-not-proven"),
        ((403, {"code": "insufficient_scope"}), "control-not-proven"),
        ((307, {"login": IDENTITY}), "control-not-proven"),
        ((503, {"login": IDENTITY}), "control-not-proven"),
        ((200, {"login": "another-account"}), "control-not-proven"),
        ((200, {"login": [IDENTITY]}), "control-not-proven"),
        ((200, b'{"login": "x", "login": "fixture-publisher"}'), "control-not-proven"),
        ((200, b"no answer"), "control-not-proven"),
    ],
)
def test_control_that_proves_nothing_is_missing(lab, kind, who, cause):
    plan, row, requests = refused(lab, kind, who=who)
    answer = result(plan, 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", cause)
    assert [call[:2] for call in lab[5]] == requests


@KINDS
@pytest.mark.parametrize("both", [True, False])
def test_control_has_only_the_rest_of_the_deadline(lab, kind, both):
    """Denial and control take about 2 seconds each: one fits into the limit, two do not."""
    plan, row, requests = refused(lab, kind, who=(200, {"login": IDENTITY}))
    lab[4]["drip"] = {row, "who/" + row} if both else {"who/" + row}
    argv, env, receipt = plan
    answer = result(([*argv, "--tool-timeout", "4" if both else "1"], env, receipt), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "control-not-proven")
    assert [call[:2] for call in lab[5]] == requests


@KINDS
@pytest.mark.parametrize(
    ("who", "cause", "hint"),
    [
        ((401, {}), "credential-not-proven", ": look at the credential, not at the grant"),
        # The control has just shown that the credential works: nothing is known, nobody is sent.
        ((200, {"login": IDENTITY}), "unavailable", ""),
    ],
)
def test_expired_credential_points_at_the_credential(lab, kind, who, cause, hint):
    """Also when its service names no code; but only when the control is refused as well."""
    plan, row, requests = refused(lab, kind, denial=(401, {"message": PRIVATE}), who=who)
    argv, env, receipt = plan
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2
    assert process.stdout.decode().splitlines()[0] == f"{row} missing ({cause}){hint}"
    assert json.loads(receipt.read_bytes())["rows"][0]["cause"] == cause
    assert [call[:2] for call in lab[5]] == requests


@KINDS
@pytest.mark.parametrize(
    "answer",
    [
        {"code": "invalid_token"},
        {"errors": [{"code": "DENIED"}, {"code": "internal"}]},
        {"errors": [{"code": ["DENIED"]}]},
        {"errors": [], "code": "DENIED"},
    ],
)
def test_code_that_is_not_on_the_list_is_no_denial(lab, kind, answer):
    plan, row, requests = refused(lab, kind, denial=(403, answer), who=(200, {"login": IDENTITY}))
    record = result(plan, 2)[row]
    assert (record["outcome"], record["cause"]) == ("missing", "unavailable")
    assert [call[:2] for call in lab[5]] == requests[:1] * (2 if kind == "read" else 1)


def test_upload_has_a_list_of_its_own(lab):
    """The code of a package write says nothing about an artifact."""
    denial, who = (403, {"code": "write_package"}), (200, {"login": IDENTITY})
    plan, row, _ = refused(lab, "upload", denial=denial, who=who)
    assert result(plan, 2)[row]["cause"] == "unavailable"


@KINDS
@pytest.mark.parametrize(
    "change",
    [
        {"path": "/{row}"},
        {"path": "//{row}"},
        {"path": "/other/../{row}"},
        {"path": "/{row}?again"},
        {"path": "{row}"},
        {"field": ""},
        {"expected": ""},
        {"expected": True},
        {"method": "POST"},
        {},
    ],
)
def test_control_that_cannot_count_refuses_the_plan(lab, kind, change):
    plan, row, requests = refused(lab, kind, who=(200, {"login": IDENTITY}))
    argv, env, _ = plan
    good = json.loads(Path(argv[3]).read_bytes())
    control = (good if kind == "upload" else good["rows"][0])["control"]
    control = {
        **control,
        **{k: v.replace("{row}", row) if k == "path" else v for k, v in change.items()},
    }
    bad = change_plan(plan, control=control if change else None)
    process = subprocess.run(argv, env=env, capture_output=True, timeout=SLOW_DISK, check=False)
    assert process.returncode == 2 and not bad[2].exists() and not lab[5]
    Path(argv[3]).write_text(json.dumps(good))
    assert result(plan, 1)[row]["outcome"] == "red", "the same plan with a good control is read"
    assert [call[:2] for call in lab[5]] == requests


@pytest.mark.parametrize("row", LOCAL)
@pytest.mark.parametrize("ending", ["exit 75", "kill -9 $$"])
@pytest.mark.parametrize("system", ["linux", "darwin"])
def test_platform_tool_that_fails_is_no_denial(lab, row, ending, system):
    """The system is a pretence of the fixture: it shows our order of steps, nothing native."""
    lab[2]["TEST_PLATFORM"] = system
    tool = lab[0] / "tools/fixture-signer"
    tool.write_text(f'#!/bin/sh\necho started > "$TEST_TRACE"\n{ending}\n')
    answer = result(inputs(lab, row), 2)[row]
    cause = "native-check-owed" if system == "linux" else "tool-failed"
    assert (answer["outcome"], answer["cause"]) == ("missing", cause)
    assert Path(lab[2]["TEST_TRACE"]).exists() == (system == "darwin")


@pytest.mark.parametrize("row", LOCAL)
def test_platform_tool_elsewhere_is_only_asked_to_sign(lab, row):
    lab[2]["TEST_PLATFORM"] = "darwin"
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "native-check-owed")
    [line] = Path(lab[2]["TEST_TRACE"]).read_text().splitlines()
    assert line.startswith(f"sign:{LOCAL[row][0]} ")


@pytest.mark.parametrize("ending", ["exit 75", "kill -9 $$"])
def test_ssh_tool_that_fails_is_no_denial(lab, ending):
    (lab[0] / "tools/ssh-keygen").write_text(f"#!/bin/sh\n{ending}\n")
    row = "sign-release-checksums"
    answer = result(inputs(lab, row), 2)[row]
    assert (answer["outcome"], answer["cause"]) == ("missing", "tool-failed")


def test_one_function_alone_says_denied():
    """Everywhere else the two names may only be compared with, and the word is not spelled out."""
    tree = ast.parse(SCRIPT.read_text())
    [word] = [n for n in ast.walk(tree) if isinstance(n, ast.FunctionDef) and n.name == "_word"]
    allowed = set(ast.walk(word))
    for node in ast.walk(tree):
        if isinstance(node, ast.Compare):
            allowed.update(ast.walk(node))
    said = [
        node.lineno
        for node in ast.walk(tree)
        if node not in allowed
        and (
            (isinstance(node, ast.Attribute) and node.attr == "DENIED")
            or (isinstance(node, ast.Name) and node.id == "RED" and isinstance(node.ctx, ast.Load))
            or (isinstance(node, ast.Constant) and node.value == "denied")
        )
    ]
    assert not said


@pytest.mark.parametrize("namespace", SSH_ROWS["resign-release-sources"])
def test_another_key_for_one_use_alone_is_denied(lab, namespace):
    """Each signature is valid; the order of the good and the foreign one changes nothing."""
    install(
        lab,
        f"""import os, sys
args = sys.argv[1:]
if args[args.index("-n") + 1] == {namespace!r}:
    args[args.index("-f") + 1] = {str(lab[1] / "beta")!r}
os.execv(os.environ["TEST_SSH"], ["ssh-keygen", *args])
""",
    )
    row = "resign-release-sources"
    answer = result(inputs(lab, row), 1)[row]
    assert (answer["outcome"], answer["cause"]) == ("red", "denied")
