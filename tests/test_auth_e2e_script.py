"""The accounts end-to-end gate script (specs/DREAMFERENCE_AUTH.md §17, tail row 6).

Dry runs, plus real runs against a fake `ssh` on PATH that records every call (no machine is
touched), and the node helper's pure parts.
"""

import base64
import importlib.util
import json
import os
import py_compile
import re
import shutil
import subprocess
import sys
import threading
import urllib.request
from contextlib import nullcontext
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import ModuleType
from typing import Any, ClassVar

import pytest

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="POSIX shell script")
SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "auth_e2e.sh"
HELPER = SCRIPT.with_name("auth_e2e_node.py")
STEPS = [
    "E0a",
    "E0b",
    "E0c",
    "E0d",
    "E1",
    "E2",
    "E3",
    "E4",
    "E5",
    "E6",
    "E7",
    "E8",
    "E9",
    "E9b",
    "E10",
    "E11",
    "E12",
    "E13",
    "E14",
    "E15",
]


# A fake ssh: records the host and the command, swallows stdin (the staged files), and answers
# like a node would, with credentials in its output so the masking can be checked.
FAKE_SSH = """#!/usr/bin/env bash
host=""; tty=""
for a in "$@"; do
  case "$a" in
    -tt) tty=" [tty]" ;;
    -o|BatchMode=*|ConnectTimeout=*) ;;
    *) [ -z "$host" ] && host="$a" || cmd="$a" ;;
  esac
done
printf '%s\\t%s%s\\n' "$host" "$cmd" "$tty" >> "$FAKE_SSH_LOG"
cat > /dev/null
case "$cmd" in
  *"--version"*) echo "ragon-admin 0.9.9-test" ;;
  *" unauth "*) echo "ok   a bad credential gets 401"; echo "refusals_rise=1" ;;
  *" sdk "*) echo "Authorization: Bearer abc.def-ghi"; echo "key sk-ragon-AbC123_x"; echo "id eyJhbGc.eyJzdWIi.c2ln" ;;
esac
case "$cmd" in *"$FAKE_SSH_FAIL"*) [ -n "$FAKE_SSH_FAIL" ] && exit 7 ;; esac
case "$cmd" in *"$FAKE_SSH_HANG"*) [ -n "$FAKE_SSH_HANG" ] && exec sleep 60 ;; esac
exit 0
"""


def _run(*args: str, env: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", str(SCRIPT), *args],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        env=env,
    )


def _fake(tmp_path: Path, fail: str = "") -> tuple[dict[str, str], Path, Path]:
    """A PATH with the fake ssh first, its call log, and an evidence folder with the person steps."""
    if shutil.which("timeout") is None:
        pytest.skip("auth_e2e.sh requires GNU timeout to invoke the fake ssh")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    (bin_dir / "ssh").write_text(FAKE_SSH, encoding="utf-8")
    (bin_dir / "ssh").chmod(0o755)
    calls = tmp_path / "ssh-calls.log"
    evidence = tmp_path / "evidence"
    evidence.mkdir()
    for person in ("E7", "E9b", "E11"):
        (evidence / f"{person}.env").write_text("RESULT=pass\n")
    env = {
        **os.environ,
        "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
        "FAKE_SSH_LOG": str(calls),
        "FAKE_SSH_FAIL": fail,
        "FAKE_SSH_HANG": "",
        # E11's owner step is not done here unless a test says so (never the real secrets).
        "AUTH_E2E_DISCORD_SECRETS": str(tmp_path / "no-secrets"),
    }
    return env, calls, evidence


def _real(tmp_path: Path, fail: str = "") -> tuple[subprocess.CompletedProcess[str], str, Path]:
    env, calls, evidence = _fake(tmp_path, fail)
    done = _run(
        "--primary",
        "prim",
        "--secondary",
        "sec",
        "--evidence",
        str(evidence),
        "--any-time",
        env=env,
    )
    return done, calls.read_text(encoding="utf-8"), evidence


def _helper() -> ModuleType:
    spec = importlib.util.spec_from_file_location("auth_e2e_node", HELPER)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_a_dry_run_lists_every_step_and_is_not_a_pass() -> None:
    done = _run("--primary", "a", "--secondary", "b", "--dry-run")
    assert done.returncode == 0
    for step in STEPS:
        assert f"[plan] {step}:" in done.stdout
    assert "not a gate pass" in done.stdout


def test_usage_errors_exit_two() -> None:
    assert _run("--primary", "a").returncode == 2
    assert _run("--primary", "a", "--secondary", "a").returncode == 2


def test_a_real_run_outside_the_gpu_window_is_blocked() -> None:
    done = _run("--primary", "a", "--secondary", "b", "--now", "2026-11-20 21:00")
    assert done.returncode == 3
    assert "GPU window" in done.stderr


def test_any_time_skips_the_window_check_and_says_so() -> None:
    done = _run(
        "--primary",
        "no-such-host.invalid",
        "--secondary",
        "b",
        "--now",
        "2026-11-20 21:00",
        "--any-time",
    )
    assert done.returncode == 3
    assert "GPU window" not in done.stderr
    assert "window check skipped (--any-time)" in done.stderr
    assert "unreachable" in done.stderr


def test_a_real_run_with_an_unreachable_node_is_blocked() -> None:
    done = _run(
        "--primary", "no-such-host.invalid", "--secondary", "b", "--now", "2026-11-20 12:00"
    )
    assert done.returncode == 3
    assert "unreachable" in done.stderr


def test_the_dry_run_plan_names_the_new_checks() -> None:
    plan = _run("--primary", "a", "--secondary", "b", "--dry-run").stdout
    for needle in (
        "node user add e2e-",
        " ca ",
        " signin ",
        " pty ",
        " device ",
        " key ",
        " sdk ",
        " revoke-key ",
        " web ",
        " forgejo ",
        " night ",
        " unauth ",
        " local-read ",
        " logout ",
        "E1.env",
        "E8.env",
        "WEAK",
    ):
        assert needle in plan, needle
    # E4's logout --all runs after every other primary step.
    lines = [line for line in plan.splitlines() if line.startswith("[plan] ")]
    assert lines[-1].startswith("[plan] E4:")


def test_a_dry_run_touches_no_machine(tmp_path: Path) -> None:
    env, calls, _ = _fake(tmp_path)
    done = _run("--primary", "a", "--secondary", "b", "--dry-run", env=env)
    assert done.returncode == 0
    assert not calls.exists()


def test_the_script_has_a_cleanup_trap_for_the_test_user() -> None:
    text = SCRIPT.read_text(encoding="utf-8")
    assert "trap 'rc=$?; cleanup; exit $rc' EXIT" in text
    assert "ragon-admin node user remove $TEST_USER" in text


def test_a_green_fake_run_writes_masked_evidence_and_removes_the_user(tmp_path: Path) -> None:
    done, calls, evidence = _real(tmp_path)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "GREEN" in done.stdout
    for step in [s for s in STEPS if s not in ("E7", "E9b", "E11", "E14")]:
        assert (evidence / f"{step}.log").is_file(), step
    for node in ("prim", "sec"):
        assert (evidence / f"E14-{node}.log").is_file()
    assert "--- exit: 0" in (evidence / "E5.log").read_text(encoding="utf-8")
    for driven in ("E1", "E8"):
        assert "RESULT=pass" in (evidence / f"{driven}.env").read_text(encoding="utf-8")
    sdk = (evidence / "E6.log").read_text(encoding="utf-8")
    assert "Bearer ***" in sdk and "sk-ragon-***" in sdk and "eyJ***" in sdk
    for secret in ("abc.def-ghi", "AbC123_x", "eyJhbGc.eyJzdWIi"):
        assert secret not in sdk
    summary = (evidence / "summary.txt").read_text(encoding="utf-8")
    assert "ragon-admin 0.9.9-test" in summary and "passed" in summary and "at: 20" in summary
    assert "window: any time (--any-time" in summary
    # The user is created on the primary, removed on exit, and the run folders go on both nodes.
    assert "ragon-admin node user add e2e-" in calls
    last = calls.splitlines()
    assert any(line.startswith("prim\t") and "node user remove e2e-" in line for line in last)
    assert sum("rm -rf /tmp/ragon-auth-e2e." in line for line in last) == 2
    # The password never appears in argv: only file reads of the run folder.
    assert "--password " not in calls


def test_login_status_runs_over_plain_ssh_and_the_sign_in_steps_get_a_pty(tmp_path: Path) -> None:
    # `ragon login status` prints the signed-in user without a terminal; `ragon whoami` is not used.
    _, calls, _ = _real(tmp_path)
    lines = calls.splitlines()
    assert not any("ragon whoami" in line for line in lines)
    status = [line for line in lines if "ragon login status" in line]
    signin = [line for line in lines if " signin " in line]
    assert len(status) == 1 and len(signin) >= 3
    assert not status[0].endswith("[tty]")
    assert all(line.endswith("[tty]") for line in signin)
    # Steps that do not need a terminal keep plain ssh.
    assert not any(line.endswith("[tty]") for line in lines if "ragon-admin node user list" in line)


def test_e13_revokes_a_fresh_key_on_the_primary_and_checks_the_secondary(tmp_path: Path) -> None:
    done, calls, _ = _real(tmp_path)
    lines = calls.splitlines()
    # rc.2 refuses a revocation on a secondary: the revoke is on the primary, of a key minted there.
    revoke = [line for line in lines if "revoke-fresh" in line]
    assert len(revoke) == 1 and revoke[0].startswith("prim\t")
    assert "--revoke e2e-sdk" not in calls and "user key e2e " not in calls
    accepted = [line for line in lines if "key-accepted" in line]
    refused = [line for line in lines if "key-refused" in line]
    assert len(accepted) == 1 and accepted[0].startswith("sec\t")
    assert len(refused) == 1 and refused[0].startswith("sec\t")
    assert "sleep 60" in refused[0]
    assert "[pass] E13:" in done.stdout


def test_e0d_reads_the_password_without_a_tty(tmp_path: Path) -> None:
    # user add reads the password from /dev/tty when it has one; setsid -w takes it from the pipe.
    _, calls, _ = _real(tmp_path)
    adds = [line for line in calls.splitlines() if "node user add" in line]
    assert len(adds) == 1 and "setsid -w ragon-admin node user add" in adds[0]


def test_e8_expects_the_session_cookie_the_sign_in_link_sets() -> None:
    text = HELPER.read_text(encoding="utf-8")
    assert 'startswith("ragon_session=")' in text
    assert "ragon_device=" not in text.split("def cmd_web", 1)[0].split("def session_cookie", 1)[-1]


def test_a_red_fake_run_still_removes_the_test_user(tmp_path: Path) -> None:
    done, calls, evidence = _real(tmp_path, fail=" device ")
    assert done.returncode == 1
    assert "[FAIL] E5:" in done.stdout and "RED" in done.stdout
    assert "--- exit: 7" in (evidence / "E5.log").read_text(encoding="utf-8")
    assert "node user remove e2e-" in calls


def test_a_stale_driven_pass_does_not_carry_over(tmp_path: Path) -> None:
    env, _, evidence = _fake(tmp_path, fail=" pty ")
    (evidence / "E1.env").write_text("RESULT=pass\n", encoding="utf-8")
    done = _run(
        "--primary",
        "prim",
        "--secondary",
        "sec",
        "--evidence",
        str(evidence),
        "--any-time",
        env=env,
    )
    assert "[FAIL] E1:" in done.stdout


def test_e14_needs_the_refusal_count_to_rise_on_both_nodes(tmp_path: Path) -> None:
    done, _, _ = _real(tmp_path, fail=" unauth ")
    assert "[FAIL] E14:" in done.stdout


def test_the_node_helper_compiles_and_its_checks_hold(tmp_path: Path) -> None:
    py_compile.compile(str(HELPER), cfile=str(tmp_path / "helper.pyc"), doraise=True)
    helper = _helper()
    masked = helper.mask(
        'Bearer abc.def {"access_token": "xyz", "password": "pw"} sk-ragon-K1 eyJa.b.c'
    )
    for secret in ("abc.def", "xyz", '"pw"', "K1", "eyJa.b"):
        assert secret not in masked, secret
    assert helper.error_shape(
        {"error": {"message": "m", "type": "invalid_request_error", "param": None, "code": "x"}}
    )
    assert not helper.error_shape({"detail": "no"})
    rows = (
        "2026-11-24\tnode1\tcodex\tsrc-a\t3 requests\n2026-11-24\tnode2\tragon\tsrc-b\t4 requests\n"
    )
    assert helper.unauth_rows(rows) == 7
    assert helper.tampered("abc") != "abc"
    assert helper.tampered("abc") == "abA"
    assert helper.main(["auth_e2e_node.py", "nope", str(tmp_path)]) == 2
    assert helper.main(["auth_e2e_node.py", "refusals", str(tmp_path / "missing")]) == 1


def test_changes_to_ragon_web_carry_its_origin_and_reads_do_not(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    helper = _helper()
    sent = []

    class Answer:
        status = 200
        headers: ClassVar[dict[str, str]] = {}

        def read(self) -> bytes:
            return b"{}"

    def urlopen(request, timeout=None, context=None):
        sent.append((request.get_method(), request.full_url, request.get_header("Origin")))
        return Answer()

    monkeypatch.setattr(helper.urllib.request, "urlopen", urlopen)
    run = helper.Run(str(tmp_path))
    run.http("POST", f"{helper.WEB}/api/auth/device", {"user_code": "x"})
    run.http("GET", f"{helper.WEB}/signin")
    run.http("POST", f"{helper.ACCOUNTS}/oauth/token", {"a": "b"}, form=True)
    assert sent == [
        ("POST", f"{helper.WEB}/api/auth/device", helper.WEB),
        ("GET", f"{helper.WEB}/signin", None),
        ("POST", f"{helper.ACCOUNTS}/oauth/token", None),
    ]


def test_the_first_run_screen_answers_the_line_prompts_and_the_sdk_python_is_the_operators() -> (
    None
):
    source = HELPER.read_text(encoding="utf-8")
    for prompt in ("Choose 1-4: ", "Username: ", "Confirm password: ", "[y/N] "):
        assert prompt in source, prompt
    script = SCRIPT.read_text(encoding="utf-8")
    assert 'SDK="${AUTH_E2E_SDK_PYTHON:-python3} -I $RUN/auth_e2e_node.py sdk $RUN"' in script


def test_tampered_flips_one_signature_bit_and_keeps_the_token_shape() -> None:
    # Spec §7: a secondary verifies the JWT signature locally, and the signature alone never admits a
    # request, so the tampered token must be a real change to the signature, of the same shape.
    helper = _helper()
    header = base64.urlsafe_b64encode(b'{"alg":"RS256"}').decode().rstrip("=")
    payload = base64.urlsafe_b64encode(b'{"sub":"x"}').decode().rstrip("=")
    for size in range(1, 40):  # every base64 padding case
        raw = bytes(range(size))
        signature = base64.urlsafe_b64encode(raw).decode().rstrip("=")
        token = f"{header}.{payload}.{signature}"
        flipped = helper.tampered(token)
        assert flipped != token, size
        assert len(flipped) == len(token), size
        assert flipped.startswith(f"{header}.{payload}."), size
        back = base64.urlsafe_b64decode(flipped.rsplit(".", 1)[1] + "=" * (-len(signature) % 4))
        assert back[:-1] == raw[:-1], size
        assert back[-1] == raw[-1] ^ 0x01, size


def test_a_hung_node_command_fails_its_step_at_the_step_timeout(tmp_path: Path) -> None:
    # Each ssh call runs under `timeout`: a command that hangs is killed and its step fails with 124.
    env, _, evidence = _fake(tmp_path)
    env["FAKE_SSH_HANG"] = " unauth "
    env["AUTH_E2E_STEP_TIMEOUT_S"] = "1"
    done = _run(
        "--primary",
        "prim",
        "--secondary",
        "sec",
        "--evidence",
        str(evidence),
        "--any-time",
        env=env,
    )
    # The E14 unauthenticated check runs the command on both nodes: the hung call is logged with exit 124.
    assert "[FAIL] E14:" in done.stdout
    logs = [log.read_text(encoding="utf-8") for log in evidence.glob("E14-*.log")]
    assert logs and all("--- exit: 124" in log for log in logs)
    assert done.returncode != 0


def test_every_node_command_goes_through_the_step_timeout() -> None:
    text = SCRIPT.read_text(encoding="utf-8")
    assert "STEP_TIMEOUT_S=${AUTH_E2E_STEP_TIMEOUT_S:-600}" in text
    on_line = next(line for line in text.splitlines() if line.startswith("on() {"))
    assert "timeout --foreground -k 15" in on_line and " ssh " in on_line
    # No ssh call outside on(): put, run, cleanup and the E13 pipeline all go through it.
    assert [
        line for line in text.splitlines() if "ssh " in line and not line.startswith(("on()", "#"))
    ] == []


class _FakeRun:
    """Stands in for the helper's Run: every request goes through `responder`, and is recorded."""

    user = "e2e-user"
    ctx = None

    def __init__(self, responder: Any) -> None:
        self.responder = responder
        self.calls: list[dict[str, Any]] = []

    def secret(self, name: str) -> str:
        return "pw" if name == "pass" else "sk-fresh"

    def password_token(self) -> str:
        return "tok"

    def http(  # noqa: PLR0913
        self,
        method: str,
        url: str,
        body: Any = None,
        bearer: str | None = None,
        form: bool = False,
        headers: dict[str, str] | None = None,
        opener: Any = None,
    ) -> tuple[int, Any, Any]:
        call = {
            "method": method,
            "url": url,
            "body": body,
            "bearer": bearer,
            "headers": headers or {},
        }
        self.calls.append(call)
        return self.responder(call)


def _keys_responder(chat_status: int, chat_answer: Any) -> Any:
    def respond(call: dict[str, Any]) -> tuple[int, Any, Any]:
        if call["url"].endswith("/v1/models"):
            return 200, {"data": [{"id": "qwen"}]}, {}
        if call["url"].endswith("/v1/chat/completions"):
            return chat_status, chat_answer, {}
        return 404, None, {}

    return respond


INVALID_KEY = {
    "error": {
        "message": "bad key",
        "type": "invalid_request_error",
        "param": None,
        "code": "invalid_api_key",
    }
}


def test_run_http_answers_headers_whatever_their_case(tmp_path: Path) -> None:
    # The gate sends `set-cookie` in lower case; a plain dict lookup for "Set-Cookie" missed it (E8).
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.send_response(401 if self.path == "/refused" else 200)
            self.send_header("set-cookie", "ragon_session=abc; Path=/")
            self.end_headers()
            self.wfile.write(b"ok")

        def log_message(self, *args: object) -> None:
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        helper = _helper()
        run = helper.Run(str(tmp_path))
        # No proxy: the test talks to its own loopback server only.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        base = f"http://127.0.0.1:{server.server_address[1]}"
        for path, status in (("/", 200), ("/refused", 401)):
            got, _, headers = run.http("GET", base + path, opener=opener)
            assert got == status
            assert headers.get("Set-Cookie") == "ragon_session=abc; Path=/"
            assert headers.get("SET-COOKIE") == "ragon_session=abc; Path=/"
    finally:
        server.shutdown()
        server.server_close()


def test_e13_keyed_request_posts_a_one_token_chat_with_the_fresh_key() -> None:
    # GET /v1/models is open by spec, so the key check goes through a keyed chat completion.
    helper = _helper()
    fake = _FakeRun(_keys_responder(200, {"id": "x"}))
    status, _ = helper.keyed_request(fake)
    assert status == 200
    assert fake.calls[0]["method"] == "GET" and fake.calls[0]["bearer"] is None
    chat = fake.calls[1]
    assert chat["method"] == "POST" and chat["url"].endswith("/v1/chat/completions")
    assert chat["bearer"] == "sk-fresh"
    assert chat["body"] == {
        "model": "qwen",
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "hi"}],
    }


def test_e13_accepted_needs_a_200_and_refused_needs_the_keyed_401() -> None:
    helper = _helper()
    helper.cmd_key_accepted(_FakeRun(_keys_responder(200, {"id": "x"})))
    with pytest.raises(helper.Failed):
        helper.cmd_key_accepted(_FakeRun(_keys_responder(401, INVALID_KEY)))
    helper.cmd_key_refused(_FakeRun(_keys_responder(401, INVALID_KEY)))
    # A bogus key that the open /v1/models route would answer 200 to must not pass as refused.
    with pytest.raises(helper.Failed):
        helper.cmd_key_refused(_FakeRun(_keys_responder(200, {"id": "x"})))


def _forgejo_responder(page: str) -> Any:
    def respond(call: dict[str, Any]) -> tuple[int, Any, Any]:
        url = call["url"]
        if url.endswith("/user/oauth2/ragon/callback?code=1"):
            return 302, None, {"Location": "/forge/"}
        if url.endswith("/user/oauth2/ragon"):
            return 302, None, {"Location": "https://localhost:3100/oauth/authorize?client_id=c"}
        if url.endswith("/api/auth/authorize"):
            return 200, {"redirect_to": "/forge/user/oauth2/ragon/callback?code=1"}, {}
        if url == "http://127.0.0.1:3200/":
            return 200, page, {}
        if url.endswith("/api/v1/user"):
            return 403, {"message": "Only signed in user is allowed to call APIs."}, {}
        return 404, None, {}

    return respond


def test_e9_checks_the_signed_in_dashboard_not_the_api() -> None:
    helper = _helper()
    dashboard = "<html><head><title>e2e-user - Dashboard - Forgejo</title></head></html>"
    fake = _FakeRun(_forgejo_responder(dashboard))
    helper.cmd_forgejo(fake)
    assert not any(call["url"].endswith("/api/v1/user") for call in fake.calls)
    # A page without the user's dashboard title fails the step.
    with pytest.raises(helper.Failed):
        helper.cmd_forgejo(_FakeRun(_forgejo_responder('{"message": "Only signed in user"}')))


@pytest.mark.xfail(strict=True, reason="bug #5271: web open prints a bare address")
def test_e8_signs_in_through_the_web_form_and_hands_over_its_session(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    helper = _helper()
    web = "https://localhost:19100"
    cookie = "ragon_browser_device_1=fixture"
    monkeypatch.setattr(helper, "isolated_web", lambda run: nullcontext(web), raising=False)
    monkeypatch.setattr(
        helper.subprocess,
        "run",
        lambda argv, **_: subprocess.CompletedProcess(argv, 0, helper.WEB + "\n", ""),
    )

    def respond(call: dict[str, Any]) -> tuple[int, Any, Any]:
        url = call["url"]
        has_cookie = call["headers"].get("Cookie") == cookie
        signed_in = has_cookie and call["bearer"] == "tok"
        if url == f"{web}/api/admin/v1/access/logins":
            assert call["headers"]["Origin"] == web
            assert call["method"] == "POST"
            assert call["body"]["username"] == "e2e-user"
            assert call["body"]["remember_device"] is True
            return (
                (
                    200,
                    {"access_token": "tok", "refresh_token": "refresh"},
                    {"Set-Cookie": f"{cookie}; Secure; HttpOnly"},
                )
                if call["body"]["password"] == "pw"
                else (401, None, {})
            )
        if url == f"{web}/api/admin/v1/access/session":
            assert call["headers"]["Origin"] == web
            assert call["method"] == "POST" and signed_in
            assert call["body"] == {"refresh_token": "refresh"}
            return 200, {"username": "e2e-user"}, {}
        # The legacy origin answers the sign-in page too, but its bare URL opens no account.
        pages = {
            "/signin": 200,
            "/signin.js": 200,
            "/account": 200 if has_cookie else 401,
            "/account.js": 200 if has_cookie else 401,
            "/ragon/v1/users/me/keys": 200 if signed_in else 401,
            "/?": 401,
        }
        path = url.removeprefix(web).removeprefix(helper.WEB)
        if path == "/ragon/v1/users/me":
            return (200, {"username": "e2e-user"}, {}) if signed_in else (401, None, {})
        return pages.get(path, 404), None, {}

    fake = _FakeRun(respond)
    helper.cmd_web(fake)
    assert [(call["method"], call["url"].removeprefix(web)) for call in fake.calls] == [
        ("GET", "/signin"),
        ("GET", "/signin.js"),
        ("GET", "/account"),
        ("POST", "/api/admin/v1/access/logins"),
        ("POST", "/api/admin/v1/access/logins"),
        ("POST", "/api/admin/v1/access/session"),
        ("GET", "/account"),
        ("GET", "/account.js"),
        ("GET", "/ragon/v1/users/me"),
        ("GET", "/ragon/v1/users/me/keys"),
        ("GET", "/ragon/v1/users/me"),
    ]
    # Keep the signed-in browser context when testing refusal by the Account API.
    refused = fake.calls[-1]
    assert refused["bearer"] != "tok" and refused["headers"].get("Cookie") == cookie


# --- E7 driven on a test client, E11 by the Discord test bot -------------------------------------


def _gate(tmp_path: Path, *extra: str, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    return _run("--primary", "prim", "--secondary", "sec", *extra, "--any-time", env=env)


def test_the_dry_run_plans_e11_with_the_bot_and_e7_on_the_client() -> None:
    done = _run("--primary", "a", "--secondary", "b", "--client", "c", "--dry-run")
    assert done.returncode == 0
    e7 = next(line for line in done.stdout.splitlines() if "E7:" in line)
    assert "on c:" in e7 and "RAGON_GATE_NODE=b" in e7 and "xvfb-run -a npx playwright test" in e7
    e11 = next(line for line in done.stdout.splitlines() if "E11:" in line)
    assert "ragon pair discord" in e11 and "auth_e2e_discord.py" in e11


def test_e7_never_runs_against_or_on_the_fleet_primary() -> None:
    env = {**os.environ, "AUTH_E2E_FLEET_PRIMARY": "fleet"}
    for args in (
        ("--secondary", "fleet", "--client", "c"),
        ("--secondary", "b", "--client", "fleet"),
    ):
        done = _run("--primary", "a", *args, "--dry-run", env=env)
        assert done.returncode == 2 and "fleet primary" in done.stderr


def test_without_the_owner_step_e11_is_not_run_and_the_gate_stays_green(tmp_path: Path) -> None:
    env, calls, evidence = _fake(tmp_path)
    (evidence / "E11.env").unlink()
    done = _gate(tmp_path, "--evidence", str(evidence), env=env)
    assert done.returncode == 0, done.stdout + done.stderr
    assert "[not run] E11:" in done.stdout and "discord_gate_setup.sh" in done.stdout
    assert "not run 1" in (evidence / "summary.txt").read_text(encoding="utf-8")
    assert "pair discord" not in calls.read_text(encoding="utf-8")


def test_an_earlier_runs_e11_is_not_this_runs_pass(tmp_path: Path) -> None:
    """Tracker #6867: the file the bot's run wrote for another build was read as a person's pass."""
    env, _, evidence = _fake(tmp_path)
    (evidence / "E11.env").write_text(
        "RESULT=pass\nDRIVEN_BY=scripts/auth_e2e_discord.py\nAT=2026-01-01T00:00:00Z\n",
        encoding="utf-8",
    )
    done = _gate(tmp_path, "--evidence", str(evidence), env={**env, "AUTH_E2E_REQUIRE_E11": "1"})
    assert done.returncode == 1, done.stdout + done.stderr
    assert "[FAIL] E11:" in done.stdout


@pytest.mark.parametrize(
    ("said", "counts"),
    [("", False), ("VERSION=1.2.2\n", False), ("note: 1.2.3\n", False), ("VERSION=1.2.3\n", True)],
)
def test_a_persons_e11_counts_for_the_version_it_names(
    tmp_path: Path, said: str, counts: bool
) -> None:
    """Tracker #6867: a file with only RESULT=pass is of any earlier build."""
    env, _, evidence = _fake(tmp_path)
    (evidence / "E11.env").write_text(f"RESULT=pass\n{said}", encoding="utf-8")
    env |= {"AUTH_E2E_REQUIRE_E11": "1", "AUTH_E2E_RELEASE_VERSION": "1.2.3"}
    done = _gate(tmp_path, "--evidence", str(evidence), env=env)
    assert done.returncode == (0 if counts else 1), done.stdout + done.stderr
    assert ("[pass] E11:" if counts else "[FAIL] E11:") in done.stdout


def test_a_required_e11_that_was_not_run_fails_the_gate(tmp_path: Path) -> None:
    env, _, evidence = _fake(tmp_path)
    (evidence / "E11.env").unlink()
    done = _gate(tmp_path, "--evidence", str(evidence), env={**env, "AUTH_E2E_REQUIRE_E11": "1"})
    assert done.returncode == 1, done.stdout + done.stderr
    assert "[FAIL] E11:" in done.stdout and "AUTH_E2E_REQUIRE_E11" in done.stdout
    assert "RED: hold the release" in done.stdout


def test_required_e11_skips_when_timeout_is_missing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    bin_dir = tmp_path / "without-timeout"
    bin_dir.mkdir()
    for command in ("bash", "dirname", "od", "tr"):
        executable = shutil.which(command)
        assert executable is not None, command
        (bin_dir / command).symlink_to(executable)
    monkeypatch.setenv("PATH", str(bin_dir))

    with pytest.raises(pytest.skip.Exception, match="GNU timeout"):
        test_a_required_e11_that_was_not_run_fails_the_gate(tmp_path)


def test_a_broken_owner_step_fails_e11(tmp_path: Path) -> None:
    env, _, evidence = _fake(tmp_path)
    secrets = tmp_path / "no-secrets"
    secrets.mkdir()
    (secrets / "discord-test-bot-token").write_text("x\n", encoding="utf-8")
    (secrets / "discord-test-bot-token").chmod(0o644)
    (secrets / "discord-test.json").write_text(
        '{"guild": "1", "channel": "2", "bridge_bot": "3"}', encoding="utf-8"
    )
    (secrets / "discord-test.json").chmod(0o600)
    done = _gate(tmp_path, "--evidence", str(evidence), env=env)
    assert "[FAIL] E11:" in done.stdout and done.returncode == 1
    assert "x\n" not in (evidence / "E11.log").read_text(encoding="utf-8")


def _with_fake_bot(tmp_path: Path, rc: int) -> Path:
    """A copy of the gate beside a fake auth_e2e_discord.py: set up, reads the pairing from stdin."""
    scripts = tmp_path / "scripts"
    scripts.mkdir()
    for name in ("auth_e2e.sh", "auth_e2e_node.py"):
        (scripts / name).write_text(
            (SCRIPT.parent / name).read_text(encoding="utf-8"), encoding="utf-8"
        )
    (scripts / "auth_e2e_discord.py").write_text(
        "import sys\n"
        "if sys.argv[1:] == ['--check']: sys.exit(0)\n"
        "print('bot got', sys.stdin.read().strip() or 'nothing', 'tag', sys.argv[1])\n"
        f"sys.exit({rc})\n",
        encoding="utf-8",
    )
    return scripts / "auth_e2e.sh"


@pytest.mark.parametrize("rc", [0, 1])
def test_a_set_up_e11_pipes_the_pairing_to_the_bot_and_a_person_file_does_not_count(
    tmp_path: Path, rc: int
) -> None:
    env, calls, evidence = _fake(tmp_path)
    script = _with_fake_bot(tmp_path, rc)
    done = subprocess.run(
        [
            "bash",
            str(script),
            "--primary",
            "prim",
            "--secondary",
            "sec",
            "--evidence",
            str(evidence),
            "--any-time",
        ],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
        env=env,
    )
    pair = [
        line
        for line in calls.read_text(encoding="utf-8").splitlines()
        if "ragon pair discord" in line
    ]
    assert len(pair) == 1 and pair[0].startswith("prim\t") and "RAGON_HOME=" in pair[0]
    log = (evidence / "E11.log").read_text(encoding="utf-8")
    assert "bot got" in log and "tag" in log
    if rc == 0:
        assert "[pass] E11:" in done.stdout and "DRIVEN_BY" in (evidence / "E11.env").read_text(
            encoding="utf-8"
        )
    else:
        # The person's stale E11.env was removed: a failing bot fails the gate.
        assert "[FAIL] E11:" in done.stdout and not (evidence / "E11.env").exists()
        assert done.returncode == 1


def test_e7_with_a_client_drives_the_packaged_app_and_stages_the_user_there(tmp_path: Path) -> None:
    env, calls, evidence = _fake(tmp_path)
    done = _gate(
        tmp_path,
        "--client",
        "cli",
        "--evidence",
        str(evidence),
        env={**env, "AUTH_E2E_RELEASE_VERSION": "1.2.3"},
    )
    assert done.returncode == 0, done.stdout + done.stderr
    assert "[pass] E7:" in done.stdout and "DRIVEN_BY" not in done.stdout
    lines = calls.read_text().splitlines()
    e7 = [
        line
        for line in lines
        if line.startswith("cli\t") and "playwright test -c" in line and "gate-signin" in line
    ]
    assert len(e7) == 1
    assert (
        "RAGON_GATE_NODE=sec" in e7[0]
        and "RAGON_GATE_VERSION=1.2.3" in e7[0]
        and "xvfb-run -a" in e7[0]
    )
    e9b = [
        line
        for line in lines
        if line.startswith("cli\t") and "playwright test -c" in line and "gate-forge" in line
    ]
    assert len(e9b) == 1 and "RAGON_GATE_NODE=prim" in e9b[0] and "xvfb-run -a" in e9b[0]
    assert "[pass] E9b:" in done.stdout
    assert any(
        line.startswith("cli\t") and "mkdir -m 700 /tmp/ragon-auth-e2e." in line for line in lines
    )
    assert any(line.startswith("cli\t") and "command -v xvfb-run" in line for line in lines)
    assert sum("rm -rf /tmp/ragon-auth-e2e." in line for line in lines) == 3
    assert "RESULT=pass" in (evidence / "E7.env").read_text(encoding="utf-8")


def test_the_release_version_defaults_to_the_primarys(tmp_path: Path) -> None:
    env, calls, evidence = _fake(tmp_path)
    _gate(tmp_path, "--client", "cli", "--evidence", str(evidence), env=env)
    assert "RAGON_GATE_VERSION=0.9.9-test" in calls.read_text(encoding="utf-8")


def test_a_client_without_the_app_or_a_display_blocks_the_run(tmp_path: Path) -> None:
    env, _, evidence = _fake(tmp_path, fail="command -v xvfb-run")
    done = _gate(tmp_path, "--client", "cli", "--evidence", str(evidence), env=env)
    assert done.returncode == 3 and "lacks xvfb-run" in done.stderr


def test_e15_reads_the_account_over_the_plain_http_loopback_gate() -> None:
    # The node's own machine writes `http://localhost:8000` as the base address; with an account the
    # app server must still answer `account/read` (0.9.9 refused it: "must use an HTTPS origin").
    helper = _helper()
    assert helper.PLAIN_GATE == "http://localhost:8000"
    ok = '{"id":1,"result":{}}\n{"id":2,"result":{"account":{"type":"chatgpt"},"requiresOpenaiAuth":false}}\n'
    assert helper.account_read_answer(ok) == {
        "account": {"type": "chatgpt"},
        "requiresOpenaiAuth": False,
    }
    refused = (
        '{"id":2,"error":{"code":-32600,"message":"workspace backend must use an HTTPS origin"}}\n'
    )
    assert helper.account_read_answer(refused) is None
    assert helper.account_read_answer("not json\n") is None


def _local_read(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    turn_code: int,
    turn_text: str,
    stderr: str = "",
    account_email: str = "ann",
) -> list[list[str]]:
    """Runs E15's helper with `ragon` faked: the account read answers, the turn as given."""
    helper = _helper()
    (tmp_path / "home").mkdir()
    for name in ("auth.json", "primary.json"):
        (tmp_path / "home" / name).write_text("{}")
    (tmp_path / "user").write_text("ann\n")
    calls: list[list[str]] = []

    def fake_run(argv: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        calls.append(argv)
        assert kwargs["env"]["RAGON_API_KEY"] == ""
        if argv[1] == "app-server":
            asked = json.loads(kwargs["input"].splitlines()[2])
            assert asked["params"]["refreshToken"] is True
            account = {"type": "chatgpt", "email": account_email}
            stdout = json.dumps({"id": 2, "result": {"account": account}}) + "\n"
            return subprocess.CompletedProcess(argv, 0, stdout, "")
        if turn_text:
            Path(argv[argv.index("-o") + 1]).write_text(turn_text, encoding="utf-8")
        return subprocess.CompletedProcess(argv, turn_code, "", stderr)

    monkeypatch.setattr(helper.subprocess, "run", fake_run)
    helper.cmd_local_read(helper.Run(str(tmp_path)))
    return calls


def test_e15_sends_one_turn_after_the_account_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    calls = _local_read(tmp_path, monkeypatch, 0, "pong")
    assert [call[:2] for call in calls] == [["ragon", "app-server"], ["ragon", "exec"]]
    config = (tmp_path / "local-read-home" / "config.toml").read_text(encoding="utf-8")
    assert 'chatgpt_base_url = "http://localhost:8000/backend-api/"' in config


def test_e15_refuses_an_account_that_is_not_the_runs_user(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    with pytest.raises(Exception, match="not another"):
        _local_read(tmp_path, monkeypatch, 0, "pong", account_email="mallory")


@pytest.mark.parametrize(
    ("code", "text", "stderr"),
    [
        (1, "", "workspace backend must use an HTTPS origin"),
        (0, "", ""),
        (0, "pong", "must use an HTTPS origin"),
    ],
)
def test_e15_fails_when_the_turn_is_refused_or_silent(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, code: int, text: str, stderr: str
) -> None:
    helper = _helper()
    with pytest.raises(Exception) as caught:
        _local_read(tmp_path, monkeypatch, code, text, stderr)
    assert type(caught.value).__name__ == helper.Failed.__name__


@pytest.mark.parametrize(
    ("record", "branch", "ok"),
    [
        ({"status": "no-change", "result": {"last_message": "ok"}}, False, True),
        ({"status": "no-change", "result": {"last_message": ""}}, False, False),
        ({"status": "running"}, True, False),
        ({"status": "failed", "result": {"last_message": "ok"}}, True, False),
        ({"status": "done", "result": {"branch": "night/x"}}, True, True),
        ({"status": "done"}, False, False),
    ],
)
def test_e10_checks_the_expected_terminal_outcome(
    record: dict[str, Any], branch: bool, ok: bool
) -> None:
    assert _helper().night_outcome_ok(record, branch)[0] is ok


# --- E7 reload guard (patch 0042, tracker #67) ----------------------------------------------------


def test_e7_spec_reloads_in_flight_and_uses_the_current_account_controls() -> None:
    """The packaged-app E7 reloads while a sign-in is pending and watches the running app-server's account.

    The behaviour is proved by the gate's run (xvfb, packaged app); this keeps the steps from being dropped
    from the spec the gate runs, and the gate's E7 command from losing the spec.
    """
    spec = (SCRIPT.parent.parent / "desktop/electron/e2e/gate-signin.e2e.ts").read_text()
    # The sidebar's Account menu, not the retired header chip.
    assert "account-chip" not in spec
    assert (
        'name: "Account"' in spec
        and 'name: "Log out"' in spec
        and ".avatar-menu .account-name" in spec
    )
    # The sign-in is sent and the page navigates in the same script task; nothing is resubmitted.
    helper = spec[spec.index("const signInThenReload") : spec.index("// Reload guard (patch 0042)")]
    assert "account/signIn" in helper and "location.reload()" in helper
    assert spec.count("signInThenReload(") == 2  # a refused and an accepted sign-in
    # The observation is the running app-server's account/read, not the gate (which reads auth.json).
    assert "account/read" in spec and "const serverAccount" in spec
    assert "account?.email" in spec and "username ??" not in spec
    # Signed in is the sign-in together with the record of its primary, not a file that is there.
    assert "existsSync(authFile), " not in spec and spec.count("expect(loginStored()") == 4
    # The app follows a terminal: the sign-in and the sign-out there reach it without a reload, and
    # every sign-out asks about the primary again before the form is back.
    terminal = spec.index("terminalSignIn(exe, primary, home, user, password)")
    order = [
        terminal,
        spec.index("expect.poll(serverAccount", terminal),
        spec.index('terminalRagon(exe, home, ["logout"])'),
        spec.index("confirmAgain()", spec.index('terminalRagon(exe, home, ["logout"])')),
        spec.index("signInThenReload(user, `${password}x-wrong`)", terminal),
        spec.index("toBeNull()", spec.index("while (Date.now() < until)")),
        spec.index("signInThenReload(user, password)", terminal),
        spec.index("Sign out last"),
    ]
    assert order == sorted(order)
    followed = spec[terminal : spec.index("signInThenReload(user, `${password}x-wrong`)", terminal)]
    assert "page.reload()" not in followed and "putBack(" not in spec
    assert spec.count("await confirmAgain()") == 3
    assert "gate-signin" in SCRIPT.read_text()


def test_e9b_opens_ragon_web_on_the_node_over_https() -> None:
    # E9b's browser runs on the client, and `ragon web` refuses clear HTTP from another machine
    # (tracker #463). Loopback, on the node itself, is still served in clear.
    e2e = SCRIPT.parent.parent / "desktop" / "electron" / "e2e"
    spec = (e2e / "gate-forge.e2e.ts").read_text(encoding="utf-8")
    default = re.search(r"process\.env\.RAGON_GATE_FORGE_URL \|\| `([^`]+)`", spec)
    assert default is not None
    assert default.group(1) == "https://${node}.local:3100"
    for path in (SCRIPT, HELPER, *sorted(e2e.glob("gate-*.e2e.ts"))):
        clear = re.findall(
            r"http://(?!localhost\b|127\.0\.0\.1\b)[^\s\"'`]*:3100",
            path.read_text(encoding="utf-8"),
        )
        assert clear == [], path.name
