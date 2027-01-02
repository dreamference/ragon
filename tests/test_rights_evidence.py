"""K6 command tests using short-lived credentials and a loopback-only service."""

import base64
import ipaddress
import json
import os
import shutil
import socket
import subprocess
import sys
import threading
from contextlib import closing, contextmanager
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


@pytest.fixture
def lab(tmp_path, keys):
    """Supply raw facts and sanitized inputs while recording actual external calls."""
    answers, calls = {}, []

    class Service(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def respond(self):
            row = self.path.removeprefix("/")
            body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
            calls.append((self.command, row, body, {k.lower(): v for k, v in self.headers.items()}))
            if row == "artifact" and (tmp_path / "trace").exists():
                answers[row] = (409, {"message": PRIVATE})
            expected_method = "POST" if row == "artifact" else "GET"
            token = "fixture-" + AUTH.get(row, "GITHUB_TOKEN")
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
            self.wfile.write(json.dumps(answer).encode())

        def __getattr__(self, name):
            if name.startswith("do_"):
                return self.respond
            raise AttributeError(name)

    host = str(ipaddress.IPv4Address(0x7F000001))
    with ThreadingHTTPServer((host, 0), Service) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()
        folder = tmp_path / "scratch"
        folder.mkdir()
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


def inputs(lab, *rows, run="7", promotion=False, clock=True):
    """Serialize only public inputs, then invoke the command as a subprocess."""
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
    process = subprocess.run(argv, env=env, capture_output=True, timeout=12, check=False)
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
    code, outcome = {
        "right": (0, "green"),
        "wrong": (1, "red"),
        "other-identity": (1, "red"),
        "empty": (2, "missing"),
    }[case]
    rows = result(inputs(lab, row, clock=case != "right"), code)
    assert rows[row]["outcome"] == outcome
    trace = Path(env["TEST_TRACE"])
    if case == "right":
        labels = [line.split()[0] for line in trace.read_text().splitlines()]
        expected = [
            f"{action}:{kind}"
            for kind in SSH_ROWS.get(row, [probe])
            for action in ("sign", "verify")
        ]
        assert sorted(labels) == sorted(expected)
    assert not lab[5]
    assert not list((lab[0] / "scratch").iterdir())


@pytest.mark.parametrize("row", NT)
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
        "wrong-fact": ("red", "denied", 1),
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
    rows = result(inputs(lab, "sign-release-checksums", promotion=True), 1)
    assert rows["artifact"]["outcome"] == "red"
    assert [call[:2] for call in lab[5]] == [("POST", "artifact")]
    assert not Path(lab[2]["TEST_TRACE"]).exists()


def test_tool_prints_key(lab):
    lab[2]["TEST_NOISY"] = "1"
    row = "sign-release-checksums"
    assert result(inputs(lab, row), 1)[row]["outcome"] == "red"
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
        line.split(maxsplit=1)[1]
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
        for folder in (lab[0] / "scratch").iterdir():
            folder.chmod(0o700)


@pytest.mark.parametrize(
    "native", ["macOS Keychain and codesign", "Windows certificate store and SignTool"]
)
def test_native_signing_integration(native):
    pytest.skip(
        f"{native} requires an isolated native runner and an approved disposable code-signing identity"
    )
