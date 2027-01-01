"""The fixture of the desktop's first sign-in tells the truth about the network, the browser and its logs."""

import asyncio
import json
import os
import socket
import ssl
import struct
import threading
from pathlib import Path

import pytest

from scripts import desktop_first_signin_check as first
from scripts import desktop_first_signin_network as network
from scripts import desktop_signin_release_check as signin
from scripts.desktop_first_signin_secrets import COMPANY_KINDS, Secrets

HOST = "fixture.local"


def hello(host: str) -> bytes:
    """The ClientHello that Python's TLS, like the launcher's and Node's, sends to `host`."""
    out = ssl.MemoryBIO()
    context = ssl.create_default_context()
    with pytest.raises(ssl.SSLWantReadError):
        context.wrap_bio(ssl.MemoryBIO(), out, server_hostname=host).do_handshake()
    return out.read()


def browser_hello(host: str) -> bytes:
    """The same, with the reserved cipher a browser offers first."""
    plain = hello(host)
    at = network.SESSION_ID_AT + 1 + plain[network.SESSION_ID_AT]
    size = struct.unpack(">H", plain[at : at + 2])[0]
    body = bytearray(plain[:at] + struct.pack(">H", size + 2) + b"\x3a\x3a" + plain[at + 2 :])
    body[3:5] = struct.pack(">H", len(body) - network.RECORD_HEADER)
    return bytes(body)


def test_only_a_browser_that_goes_to_the_primary_counts() -> None:
    assert network.is_browser(browser_hello(HOST), HOST)
    assert not network.is_browser(hello(HOST), HOST)
    assert not network.is_browser(browser_hello("elsewhere.local"), HOST)
    assert not network.is_browser(b"GET / HTTP/1.1\r\nHost: fixture.local\r\n\r\n", HOST)
    assert not network.is_browser(browser_hello(HOST)[: network.SESSION_ID_AT], HOST)


@pytest.mark.parametrize(
    ("sent", "counted"),
    [(browser_hello(HOST), 1), (hello(HOST), 0), (b"GET / HTTP/1.1\r\n\r\n", 0)],
)
def test_the_front_passes_everything_on_and_notes_browsers(tmp_path, sent, counted) -> None:
    got = []

    async def gate(reader, writer):
        got.append(await reader.readexactly(len(sent)))
        writer.write(b"answer")
        writer.close()

    async def go() -> bytes:
        front = network.Front(HOST, tmp_path / "browsers")
        port = await front.start()
        behind = await asyncio.start_server(gate, network.LOOPBACK, 0)
        front.gate_port = behind.sockets[0].getsockname()[1]
        reader, writer = await asyncio.open_connection(network.LOOPBACK, port)
        writer.write(sent)
        answer = await asyncio.wait_for(reader.read(), 10)
        writer.close()
        front.server.close()
        behind.close()
        return answer

    assert asyncio.run(go()) == b"answer"
    assert got == [sent]
    assert (tmp_path / "browsers").read_text().splitlines() == ["browser"] * counted


def test_a_second_row_waits_for_the_first() -> None:
    """Two runs on one machine share its name and the web port (the review of #6889)."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
        probe.bind((network.LOOPBACK, 0))
        port = probe.getsockname()[1]
    order, holds = [], threading.Event()

    def second() -> None:
        holds.wait(10)
        with network.one_row_at_a_time(port, 10):
            order.append("second")

    other = threading.Thread(target=second)
    other.start()
    with network.one_row_at_a_time(port, 1):
        holds.set()
        other.join(0.5)
        order.append("first")
        with (
            pytest.raises(RuntimeError, match="another first sign-in row"),
            network.one_row_at_a_time(port, 0),
        ):
            pass
    other.join(10)
    assert order == ["first", "second"]


def test_the_app_is_told_of_no_primary(monkeypatch) -> None:
    for name in ("DREAMFERENCE_VLLM_HOST", "CODEX_HOME", "RAGON_BIN"):
        monkeypatch.setenv(name, "told")
    monkeypatch.setenv("RAGON_GATE_CHANNEL", "chrome")
    env = first.app_env()
    assert not {"DREAMFERENCE_VLLM_HOST", "CODEX_HOME", "RAGON_BIN"} & set(env)
    assert env["RAGON_GATE_CHANNEL"] == "chrome"
    assert "PATH" in env


@pytest.mark.parametrize(("system", "kept"), [("win32", True), ("darwin", False), ("linux", False)])
def test_only_windows_keeps_the_authority_out_of_the_accounts_store(
    system, kept, tmp_path, monkeypatch
) -> None:
    monkeypatch.setattr(first.sys, "platform", system)
    told = {"RAGON_TEST_CASE_FILE": str(tmp_path / "first-sign-in")}
    assert first.guard(tmp_path) == (told if kept else {})


def test_every_row_of_the_specification_can_run_on_its_system() -> None:
    assert set(first.ROWS) == {
        f"desktop-{method}-{system}"
        for method in ("password", "company")
        for system in ("linux", "mac", "windows")
    }


@pytest.mark.parametrize("system", ["mac", "windows"])
def test_the_company_row_is_not_refused_on(system, tmp_path, monkeypatch) -> None:
    app = tmp_path / "Ragon"
    app.touch(mode=0o755)
    ran = []
    monkeypatch.setattr(first, "SYSTEM", system)
    monkeypatch.setattr(first, "run", lambda method, *_: ran.append(method) or True)
    monkeypatch.setattr("sys.argv", ["check", f"desktop-company-{system}", "--app", str(app)])
    assert first.main() == 0
    assert ran == ["company"]


def test_a_secret_is_hidden_and_its_artifact_named(tmp_path) -> None:
    seen = Secrets(tmp_path / "secrets")
    handle = seen.watch(
        lambda *_: (200, {}, {"access_token": "token-abcdef", "more": [{"user_code": "ABCD-EFGH"}]})
    )
    handle("POST", "/oauth/token", {}, b"")
    seen.add("password", "a long password")
    assert seen.clean("web server log", "GET /x?c=ABCD-EFGH token-abcdef") == (
        "GET /x?c=[redacted] [redacted]"
    )
    (tmp_path / "left").mkdir()
    (tmp_path / "left" / "trace").write_bytes(b"\x00\xffa long password\x00")
    seen.scan("Playwright files", tmp_path / "left")
    assert seen.found == {
        ("web server log", "access token"),
        ("web server log", "sign-in code"),
        ("Playwright files", "password"),
    }


def test_an_answer_without_secrets_teaches_nothing(tmp_path) -> None:
    seen = Secrets(tmp_path / "secrets")
    seen.learn({"error": {"code": "denied"}, "code": "denied", "access_token": None})
    assert seen.known() == {}


@pytest.mark.parametrize("leak", ["", "said", "raised"])
def test_a_row_that_leaks_fails_and_names_no_secret(leak, tmp_path, monkeypatch, capsys) -> None:
    async def check(_method, _app, _root, seen):
        seen.add("password", "a long password")
        if leak == "said":
            first.sys.stderr.write("login with a long password\n")
        if leak == "raised":
            raise RuntimeError("no login with a long password")
        return True

    monkeypatch.setattr(first, "check", check)
    monkeypatch.setattr(first, "WEB_PORT_ON_PRIMARY", 0)
    assert first.run("password", Path("app"), tmp_path) is (leak == "")
    said = capsys.readouterr().err
    assert "a long password" not in said
    assert ("The fixture output holds a secret: password." in said) is (leak != "")


@pytest.mark.parametrize("missing", ["", "cookie", "identity token"])
def test_a_company_row_that_learned_too_little_fails(
    missing, tmp_path, monkeypatch, capsys
) -> None:
    """A search for nothing finds nothing, so what was searched for counts too."""

    async def check(_method, _app, _root, seen):
        for kind in COMPANY_KINDS - {missing}:
            seen.add(kind, f"the value of {kind}")
        return True

    monkeypatch.setattr(first, "check", check)
    monkeypatch.setattr(first, "WEB_PORT_ON_PRIMARY", 0)
    assert first.run("company", Path("app"), tmp_path) is (missing == "")
    assert ("one kind of secret" in capsys.readouterr().err) is (missing != "")


@pytest.mark.skipif(os.name == "nt", reason="the stand-in for node is a shell script")
@pytest.mark.parametrize("passes", [True, False])
def test_the_spec_s_outputs_are_cleaned_whatever_the_result(tmp_path, monkeypatch, passes) -> None:
    """Every output goes through `hide`, a passing run's too: a leak there is a leak."""
    status = "passed" if passes else "failed"
    result = {"status": status, "errors": [] if passes else [{"message": "got token-abcdef"}]}
    report = {
        "suites": [{"specs": [{"tests": [{"expectedStatus": "passed", "results": [result]}]}]}]
    }
    node = tmp_path / "node"
    node.write_text(
        f"#!/bin/sh\necho 'token-abcdef' >&2\ncat <<'E'\n{json.dumps(report)}\nE\nexit {int(not passes)}\n"
    )
    node.chmod(0o755)
    monkeypatch.setattr(signin, "DISPLAY", ())
    monkeypatch.setattr(signin, "ELECTRON", tmp_path)
    seen = Secrets(tmp_path / "secrets")
    seen.add("access token", "token-abcdef")
    env = {"PATH": f"{tmp_path}:/usr/bin:/bin"}
    assert asyncio.run(signin.run_spec(env, "unused password", "x", hide=seen.clean)) is passes
    assert ("Playwright output", "access token") in seen.found
    assert (("Playwright report", "access token") in seen.found) is not passes
