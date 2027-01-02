"""Exercise the protected workflow's commands with both services on loopback."""

import hashlib
import json
import os
import subprocess
import sys
import threading
from datetime import UTC, datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from itertools import combinations
from urllib.parse import parse_qs, urlsplit

import pytest
import yaml
from test_rights_image import CANARY, MEDIA, PACKAGES, ROOT, ROWS, TAG, Handler, registry  # noqa: F401

NIGHT = ROOT / "scripts/rights_night.py"
WORKFLOWS = ROOT / ".github/workflows"
STATES = {"in_progress", "queued", "waiting", "pending", "requested"}
MANIFEST = "application/vnd.oci.image.manifest.v1+json"


def api_handler(state, calls):
    class Api(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_GET(self):
            assert self.headers["Authorization"] == "Bearer " + CANARY
            url = urlsplit(self.path)
            query = parse_qs(url.query)
            page = int(query.get("page", ["1"])[0])
            calls.append((url.path.split("/")[-2], query["status"][0], page))
            self.send_response(503 if state["fail"] or page == 2 else 200)
            active = state["active"]
            if "moving_run" in state:
                workflow, status, _ = calls[-1]
                before, after = state["moving_run"]
                active = (workflow, status) == before
                if (workflow, status) == after:
                    state["moving_run"] = (after, after)
            if state.get("malformed_link"):
                self.send_header("Link", "invalid")
            elif state["page"] and page == 1:
                self.send_header(
                    "Link",
                    "<https://api.github.com"
                    + self.path.replace("page=1&", "page=2&")
                    + '>; rel="next"',
                )
            self.end_headers()
            if state.get("ambiguous"):
                self.wfile.write(b'{"workflow_runs":[],"total_count":1,"total_count":0}')
                return
            self.wfile.write(
                json.dumps(
                    {"total_count": int(active), "workflow_runs": [{"id": 2}] if active else []}
                ).encode()
            )

    return Api


def workflow_shell(folder, env, pin, wrapper, job):
    shim = folder / "python3"
    shim.write_text(
        '#!/bin/sh\nexec "$FIXTURE_PYTHON" "$FIXTURE_WRAPPER" "$@" --pin "$FIXTURE_PIN"\n'
    )
    shim.chmod(0o700)
    env.update(
        PATH=str(folder) + os.pathsep + env["PATH"],
        FIXTURE_PYTHON=sys.executable,
        FIXTURE_WRAPPER=str(wrapper),
        FIXTURE_PIN=str(pin),
        RUNNER_TEMP=str(folder),
        GITHUB_STEP_SUMMARY=str(folder / "summary"),
    )
    steps = yaml.safe_load((WORKFLOWS / "release-rights.yml").read_text())["jobs"][job]["steps"]
    command = next(step["run"] for step in steps if step.get("id") in {"probe", "admission"})
    return ["bash", "-xc", command]


@pytest.fixture
def night(registry, tmp_path):  # noqa: F811
    _, _, tags, blobs, puts, faults, reached, resume, dest, pin, _ = registry
    wrapper = tmp_path / "loopback.py"
    source = (
        wrapper.read_text()
        .replace(
            'assert self.host == "ghcr.io"',
            'assert self.host in {"api.github.com", "ghcr.io"}',
        )
        .replace(
            'os.environ["FIXTURE_PORT"]',
            'os.environ["FIXTURE_API_PORT" if self.host == "api.github.com" else "FIXTURE_PORT"]',
        )
    )
    hooks = """
import json, pathlib
original_response = http.client.HTTPConnection.getresponse
responses = 0
def response(conn):
    global responses
    answer = original_response(conn)
    if conn.host == 'ghcr.io':
        responses += 1
        if responses == 1 and os.getenv('RAISE_PRIVATE'):
            raise RuntimeError(os.environ['GITHUB_TOKEN'])
        if str(responses) == os.environ.get('STOP_AFTER_RESPONSE'):
            os._exit(73)
    return answer
http.client.HTTPConnection.getresponse = response
original_replace = pathlib.Path.replace
def replace(src, dst):
    value = original_replace(src, dst)
    if dst.name == os.environ.get('STOP_AFTER_RECEIPT'):
        os._exit(73)
    if dst.name == os.environ.get('FALSE_GREEN'):
        record = json.loads(dst.read_bytes())
        dst.write_text(json.dumps(dict(record, outcome="green", cause="verified")))
    if dst.name == os.environ.get('BREAK_RECEIPT'):
        dst.unlink()
    return value
pathlib.Path.replace = replace
"""
    wrapper.write_text(source.replace("runpy.run_path", hooks + "\nrunpy.run_path"))
    image_types = {
        hashlib.sha256(blobs[pkg]).hexdigest(): kind
        for pkg, kind in zip(PACKAGES, (MEDIA, MANIFEST), strict=True)
    }
    types_json = json.dumps({"sha256:" + digest: kind for digest, kind in image_types.items()})
    state = {"active": False, "page": False, "fail": False}
    calls = []

    class Registry(Handler):
        def do_GET(self):  # noqa: N802 - standard library handler
            if self.path.startswith("/token?"):
                return self.session()
            self.manifest()
            return None

        def do_PUT(self):  # noqa: N802 - standard library handler
            self.manifest()

        def manifest(self):
            _, _, _, pkg, _, ref = self.path.split("/")
            assert self.headers["Authorization"] == "Bearer " + CANARY
            media = MANIFEST if pkg == PACKAGES[1] else MEDIA
            body = blobs[pkg]
            if self.command == "PUT":
                assert self.headers["Content-Type"] == media
                assert ref == TAG and self.rfile.read(int(self.headers["Content-Length"])) == body
                puts.append((pkg, ref, body))
                if state.pop("start_release_before_apply", False):
                    state["active"] = True
                tags[pkg][ref] = body
            fault = faults.get((pkg, self.command, ref))
            if fault:
                return self.fault_reply((pkg, self.command, ref), fault, body, body)
            self.reply(201 if self.command == "PUT" else 200, body, media)
            return None

    Registry.faults, Registry.tags = faults, tags
    Registry.reached, Registry.resume = reached, resume

    from socket import INADDR_LOOPBACK, inet_ntoa

    addr = (inet_ntoa(INADDR_LOOPBACK.to_bytes(4, "big")), 0)
    with (
        ThreadingHTTPServer(addr, api_handler(state, calls)) as server,
        ThreadingHTTPServer(addr, Registry) as images,
    ):
        registry_port = images.server_port
        image_thread = threading.Thread(target=images.serve_forever)
        image_thread.start()
        thread = threading.Thread(target=server.serve_forever)
        thread.start()

        def run(
            mode="run",
            *,
            line="release/one",
            folder=dest,
            wait=True,
            options=(),
            workflow=None,
            **extra,
        ):
            env = dict(
                {
                    k: os.environ[k]
                    for k in (
                        "PATH",
                        "PYTHONPATH",
                        "TMPDIR",
                        "COVERAGE_PROCESS_START",
                        "COVERAGE_FILE",
                    )
                    if k in os.environ
                },
                GITHUB_REPOSITORY="dreamference/ragon",
                GITHUB_REF="refs/heads/" + line,
                GITHUB_SHA="b" * 40,
                GITHUB_RUN_ID="12",
                GITHUB_RUN_ATTEMPT="1",
                RIGHTS_IMAGE_TYPES=types_json,
                GITHUB_ACTOR="fixture",
                GITHUB_TOKEN=CANARY,
            )
            env.update(extra)
            env.update(
                {"FIXTURE_API_PORT": str(server.server_port), "FIXTURE_PORT": str(registry_port)}
            )
            args = [
                sys.executable,
                str(wrapper),
                str(NIGHT),
                mode,
                "--pin",
                str(pin),
                "--receipt",
                str(folder / "night.json"),
                *options,
            ]
            shell = (
                workflow_shell(folder, env, pin, wrapper, workflow)
                if workflow
                else ["bash", "-xc", 'set +x; exec "$@"', "fixture", *args]
            )
            proc = subprocess.Popen(
                shell,
                cwd=ROOT,
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            if not wait:
                return proc
            out, err = proc.communicate(timeout=20)
            raw = (
                (folder / "night.json").read_bytes()
                if (folder / "night.json").exists()
                else b"null"
            )
            assert CANARY.encode() not in out + err + raw
            return proc.returncode, out.decode(), json.loads(raw)

        try:
            yield run, state, calls, puts, tags, faults, reached, resume, pin, dest
        finally:
            resume.set()
            server.shutdown()
            thread.join()
            images.shutdown()
            image_thread.join()


def test_try_defers_to_real_release_without_deadlock(night):
    run, state, calls, puts, *_ = night
    assert run("check")[0] == 0
    assert {s for _, s, _ in calls} == STATES
    assert calls == [
        (workflow, state, 1)
        for state in ("requested", "pending", "waiting", "queued", "in_progress", "waiting", "queued")
        for workflow in ("release.yml", "release-promote.yml", "resign-sources.yml")
    ]
    for subject in ("active", "page", "fail", "ambiguous", "malformed_link"):
        state[subject] = True
        for mode in ("check", "run"):
            status, _, receipt = run(mode)
            assert {r["control"] for r in receipt["rows"]} == {"matched"}
            assert status and {r["cause"] for r in receipt["rows"]} == {"deferred"}
        state[subject] = False
    assert any(page == 2 for _, _, page in calls)
    assert not puts


def test_release_starting_between_check_and_put_is_unharmed(night):
    run, state, _, puts, tags, *_ = night
    original = {pkg: dict(values) for pkg, values in tags.items()}
    state["start_release_before_apply"] = True
    assert run()[0] != 0
    assert tags == original and len(puts) == 1


def test_night_reports_each_denial_before_any_release(night):
    run, _, _, _, _, faults, *_ = night
    for pkg in PACKAGES:
        faults[pkg, "PUT", TAG] = (403, "DENIED")
        status, out, record = run()
        assert status and out.count("writable") == out.count("denied") == 1
        assert pkg + "/settings" in out
        assert {r["outcome"] for r in record["rows"]} == {"green", "red"}
        faults.clear()
    assert run(FIXTURE_ERROR="tls")[0] != 0
    status, _, receipt = run(RAISE_PRIVATE="yes")
    assert status and [r["outcome"] for r in receipt["rows"]] == ["missing", "green"]


def test_receipt_binding_and_independent_lines(night, tmp_path):
    run, _, _, puts, tags, faults, reached, resume, pin, dest = night
    other = tmp_path / "other"
    other.mkdir()
    faults[PACKAGES[0], "PUT", TAG] = "pause"
    proc = run(folder=other, line="release/two", wait=False)
    try:
        assert reached.wait(5) and run()[0] == 0
    finally:
        resume.set()
    proc.communicate(timeout=10)
    assert proc.returncode == 0 and len(puts) == 4 and all(list(t) == [TAG] for t in tags.values())
    assert run("verify")[0] == 0 and run("verify", line="release/two")[0] != 0
    assert run("verify", options=("--not-before", "2999-01-01T00:00:00+00:00"))[0] != 0
    path = dest / "night.json"
    original = path.read_bytes()
    sources = (
        NIGHT,
        ROOT / "scripts/rights_image.py",
        ROOT / "scripts/rights_manifest.py",
        WORKFLOWS / "release-rights.toml",
        pin,
        WORKFLOWS / "release-rights.yml",
    )
    expected = hashlib.sha256(b"".join(hashlib.sha256(p.read_bytes()).digest() for p in sources))
    refs = json.loads(pin.read_bytes())["model"]["engines"]["ragon"]["images"]
    types = {
        ref.partition("@")[2]: kind
        for ref, kind in zip(refs.values(), (MEDIA, MANIFEST), strict=True)
    }
    expected.update(hashlib.sha256(json.dumps(types).encode()).digest())
    assert json.loads(original)["digest"] == expected.hexdigest()
    for change in ({"time": "2999-01-01T00:00:00+00:00"}, {"rows": []}):
        path.write_text(json.dumps(dict(json.loads(original), **change)))
        assert run("verify")[0] != 0
    path.write_bytes(original)
    pin.write_bytes(pin.read_bytes() + b" ")
    assert run("verify")[0] != 0


def test_workflow_question_covers_all_publish_callers(monkeypatch):
    flow = yaml.safe_load((WORKFLOWS / "release-rights.yml").read_text())
    assert (flow.get("on") or flow.get(True)) == {"workflow_dispatch": None}
    check, write = (flow["jobs"][k] for k in ("check", "try"))
    assert write["needs"] == "check" and write["environment"] == "release"
    assert write["concurrency"] == {
        "group": "release-rights-try-${{ github.ref }}",
        "cancel-in-progress": False,
    }
    assert write["permissions"] == dict(check["permissions"], packages="write")
    assert set(check["permissions"].values()) == {"read"}
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    from rights_night import RELEASE_WORKFLOWS

    paths = [*WORKFLOWS.glob("*.yml"), *WORKFLOWS.glob("*.yaml")]
    workflows = {p.name: yaml.safe_load(p.read_text()) for p in paths}
    needed = {"resign-sources.yml"}
    for name, doc in workflows.items():
        for key, job in doc["jobs"].items():
            if (name, key) == ("release-rights.yml", "try"):
                continue
            permissions = job.get("permissions", doc.get("permissions", {}))
            if permissions == "write-all" or (
                isinstance(permissions, dict) and permissions.get("packages") == "write"
            ):
                needed.add(name)
    for name, key in (("release-promote.yml", "publish"), ("release.yml", "release")):
        doc = workflows[name]
        job = doc["jobs"][key]
        assert job["environment"] == "release" and job["permissions"]["contents"] == "write"
        assert write["concurrency"] != job.get("concurrency")
        assert write["concurrency"] != doc.get("concurrency")
    while True:
        callers = {
            name
            for name, doc in workflows.items()
            if any(
                j.get("uses", "").partition("@")[0].split("/")[-1] in needed
                for j in doc["jobs"].values()
            )
        }
        if callers <= needed:
            break
        needed |= callers
    assert set(RELEASE_WORKFLOWS) == needed


def test_http_session_never_creates_keylog(registry, tmp_path):  # noqa: F811
    start, finish, *_ = registry
    keylog = tmp_path / "session-keys"
    finish(start(SSLKEYLOGFILE=str(keylog)))
    assert not keylog.exists()


@pytest.mark.parametrize("value", ["[" * 1500 + "0" + "]" * 1500, "9" * 5000])
def test_inventory_parser_bounds_have_closed_errors(tmp_path, value):
    path = tmp_path / "inventory.toml"
    path.write_text("version = " + value)
    result = subprocess.run(
        [sys.executable, ROOT / "scripts/rights_manifest.py", path], capture_output=True
    )
    assert result.returncode == 2 and result.stderr == b"invalid TOML syntax\n"


def test_tag_lookup_accepts_alternative_manifest_types(registry, monkeypatch):  # noqa: F811
    start, finish, _, _, puts, *_ = registry
    original = Handler.handle_manifest

    def moved(self):
        if self.path.endswith("/" + TAG):
            if MANIFEST not in self.headers["Accept"]:
                return self.reply(404, b"")
            return self.reply(200, b"other bytes", MANIFEST)
        return original(self)

    monkeypatch.setattr(Handler, "handle_manifest", moved)
    assert finish(start(), expected="red")["cause"] == "digest-mismatch"
    assert not puts


def test_unwritable_receipt_refuses_before_registry_access(registry, tmp_path):  # noqa: F811
    start, _, _, _, puts, *_ = registry
    folder = tmp_path / "invalid-destination"
    folder.mkdir()
    (folder / (ROWS[0] + ".json")).mkdir()
    proc = start(0, "--receipts", str(folder))
    _, err = proc.communicate(timeout=5)
    assert proc.returncode == 2 and err == b"receipt unavailable\n" and not puts


def test_release_question_is_repeated_before_retry(night):
    run, state, _, puts, _, faults, *_ = night
    state["start_release_before_apply"] = True
    faults[PACKAGES[0], "PUT", TAG] = "lost"
    status, _, receipt = run()
    assert status and len(puts) == 1
    assert [row["cause"] for row in receipt["rows"]] == ["deferred", "deferred"]


def test_wrong_media_or_bad_pin_keeps_other_result(night):
    run, _, _, puts, _, _, _, _, pin, _ = night
    config = json.loads(pin.read_bytes())
    refs = config["model"]["engines"]["ragon"]["images"]
    for bad in ("unknown", MANIFEST, None):
        settings = {
            refs["gb10"].partition("@")[2]: bad,
            refs["strix-halo-linux"].partition("@")[2]: MANIFEST,
        }
        status, _, receipt = run(RIGHTS_IMAGE_TYPES=json.dumps(settings))
        assert status and [r["outcome"] for r in receipt["rows"]] == ["missing", "green"]
    assert {pkg for pkg, _, _ in puts} == {PACKAGES[1]}


def test_malformed_binding_refused_without_writes(night):
    run, _, _, puts, *_ = night
    status, summary, record = run(GITHUB_SHA=CANARY)
    assert status and record is None and summary.count("not known") == 2 and not puts


def test_interrupted_at_each_registry_step_or_receipt(night):
    run, _, _, _, tags, _, _, _, _, dest = night
    original = {pkg: dict(values) for pkg, values in tags.items()}
    stops = [{"STOP_AFTER_RESPONSE": str(n)} for n in range(1, 11)]
    stops += [{"STOP_AFTER_RECEIPT": name + ".json"} for name in (*ROWS, "night")]
    for stop in stops:
        assert run(**stop)[0] == 73
        assert run()[0] == 0
        assert tags == original and list(dest.iterdir()) == [dest / "night.json"]


def test_this_attempt_requires_both_receipt_and_exit(night):
    run, _, _, _, _, faults, *_ = night
    assert run()[0] == 0
    status, _, receipt = run(BREAK_RECEIPT=ROWS[0] + ".json")
    assert status and [row["cause"] for row in receipt["rows"]] == ["receipt", "verified"]
    faults[PACKAGES[0], "PUT", TAG] = (403, "DENIED")
    status, _, receipt = run(FALSE_GREEN=ROWS[0] + ".json")
    assert status and [row["cause"] for row in receipt["rows"]] == ["receipt", "verified"]


def test_workflow_shell_redacts_private_exception_and_denial(night):
    run, state, _, _, _, faults, _, _, _, dest = night
    state["active"] = True
    assert run(workflow="check")[0] != 0
    state["active"] = False
    faults[PACKAGES[1], "PUT", TAG] = (403, "DENIED")
    status, stdout, receipt = run(workflow="try", RAISE_PRIVATE="yes")
    summary = (dest / "summary").read_text()
    assert status and not stdout and CANARY not in summary
    assert [r["outcome"] for r in receipt["rows"]] == ["missing", "red"]
    assert summary.count("not known") == 3 and summary.count("denied") == 1


def test_workflow_pins_have_reviewed_registry_media_types():
    workflow = yaml.safe_load((WORKFLOWS / "release-rights.yml").read_text())
    refs = json.loads((ROOT / "ragon-rs/vectors/model-registry.json").read_bytes())["model"][
        "engines"
    ]["ragon"]["images"]
    expected = {
        refs["gb10"].partition("@")[2]: MEDIA,
        refs["strix-halo-linux"].partition("@")[2]: MANIFEST,
    }
    assert json.loads(workflow["env"]["RIGHTS_IMAGE_TYPES"]) == expected, (
        "Review the registry media types and update the release-rights workflow with the image pins"
    )


def test_one_busy_answer_alone_defers(monkeypatch):
    """Each of the questions counts by itself: one busy workflow and state is enough."""
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    import rights_night

    monkeypatch.setenv("GITHUB_TOKEN", CANARY)
    for busy in [(w, s) for w in rights_night.RELEASE_WORKFLOWS for s in rights_night.STATES]:
        monkeypatch.setattr(rights_night, "_workflow_idle", lambda _c, w, s, _h, b=busy: (w, s) != b)
        assert not rights_night.quiet(), busy


@pytest.mark.parametrize("before, after", [("queued", "in_progress"), ("requested", "queued"), ("in_progress", "waiting")])
def test_a_run_moving_forward_between_two_questions_is_seen(monkeypatch, before, after):
    """A run that exists all along moves on right after the first of the two states is asked."""
    monkeypatch.syspath_prepend(str(ROOT / "scripts"))
    import rights_night

    monkeypatch.setenv("GITHUB_TOKEN", CANARY)
    run = {"state": before}

    def answer(_conn, workflow, state, _headers):
        if workflow != "release.yml":
            return True
        idle = run["state"] != state
        if state == after:
            run["state"] = after
        return idle

    monkeypatch.setattr(rights_night, "_workflow_idle", answer)
    assert not rights_night.quiet()


def test_verify_refuses_an_old_receipt_and_another_head(night):
    run, *_, dest = night
    assert run()[0] == 0
    assert run("verify", GITHUB_SHA="c" * 40)[0] != 0
    path = dest / "night.json"
    record = json.loads(path.read_bytes())
    old = datetime.now(UTC) - timedelta(hours=25)
    path.write_text(json.dumps(dict(record, time=old.isoformat())))
    assert run("verify")[0] != 0


def assert_transition_defers(night, before, after):
    run, state, _, puts, *_ = night
    for mode in ("check", "run"):
        state["moving_run"] = (before, after)
        status, _, receipt = run(mode)
        assert status and {row["cause"] for row in receipt["rows"]} == {"deferred"}
        assert not puts


@pytest.mark.parametrize(
    "before,after",
    [
        *combinations(("requested", "pending", "waiting", "queued", "in_progress"), 2),
        ("in_progress", "waiting"),
        ("in_progress", "queued"),
    ],
)
def test_moving_release_defers_before_any_put(night, before, after):
    assert_transition_defers(night, ("release.yml", before), ("release.yml", after))


def test_called_workflow_returning_to_its_caller_defers(night):
    assert_transition_defers(night, ("release-promote.yml", "requested"), ("release.yml", "pending"))
