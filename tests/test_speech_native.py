"""The macOS native speech-to-text sidecar (SC8): conformance with the Linux sidecar's interface.

A stand-in transcriber stands for the speech model; no network, no model, no Mac.
"""

import json
import plistlib
import socket
import threading
import urllib.error
import urllib.request

import pytest

from dreamference.chat import speech_native
from dreamference.chat.speech_native import (
    FasterWhisper,
    SpeechUnavailable,
    StandInTranscriber,
    launchd_plist,
    make_server,
)
from dreamference.chat.speech_sidecar import STT_HOST_PORT, STT_MODEL, SpeechSidecar


def multipart(boundary: str, audio: bytes, media: str) -> bytes:
    """The body ragon web's client sends (ragon-rs/web/src/sidecars.rs `multipart`)."""
    body = b""
    for name, value in (("model", STT_MODEL), ("response_format", "json")):
        body += f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode()
    body += (
        f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="speech.webm"\r\n'
        f"Content-Type: {media}\r\n\r\n"
    ).encode()
    return body + audio + f"\r\n--{boundary}--\r\n".encode()


@pytest.fixture
def served():
    started = []

    def start(transcriber):
        server = make_server(transcriber, port=0)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        started.append(server)
        return f"http://127.0.0.1:{server.server_address[1]}"

    yield start
    for server in started:
        server.shutdown()
        server.server_close()


def post(base: str, body: bytes, content_type: str, path: str = "/v1/audio/transcriptions"):
    request = urllib.request.Request(
        base + path, data=body, headers={"Content-Type": content_type}, method="POST"
    )
    try:
        with urllib.request.urlopen(request, timeout=10) as answer:
            return answer.status, json.loads(answer.read())
    except urllib.error.HTTPError as exc:
        return exc.code, json.loads(exc.read())


def test_same_request_and_same_json_as_the_linux_sidecar(served):
    base = served(StandInTranscriber())
    status, answer = post(
        base,
        multipart("b0", b"\x1aE\xdf\x00audio", "audio/webm"),
        "multipart/form-data; boundary=b0",
    )
    assert status == 200
    assert answer == {"text": "stand-in audio/webm 9"}


def test_the_default_port_and_model_match_linux():
    assert speech_native.PORT == STT_HOST_PORT == 8100
    assert speech_native.MODEL == STT_MODEL


def test_health(served):
    base = served(StandInTranscriber("x"))
    with urllib.request.urlopen(base + "/health", timeout=10) as answer:
        assert json.loads(answer.read()) == {"status": "ok", "model": STT_MODEL, "device": "cpu"}


@pytest.mark.parametrize(
    ("body", "content_type", "expected"),
    [
        (b"{}", "application/json", "expected multipart"),
        (multipart("b0", b"", "audio/webm"), "multipart/form-data; boundary=b0", "empty recording"),
        (
            b'--b0\r\nContent-Disposition: form-data; name="model"\r\n\r\nx\r\n--b0--\r\n',
            "multipart/form-data; boundary=b0",
            "no file part",
        ),
    ],
)
def test_bad_requests_are_400(served, body, content_type, expected):
    status, answer = post(served(StandInTranscriber()), body, content_type)
    assert status == 400
    assert expected in answer["error"]


def test_unknown_path_is_404(served):
    status, _ = post(served(StandInTranscriber()), b"x", "text/plain", path="/nope")
    assert status == 404


def test_a_failing_model_answers_503_with_the_reason_and_the_server_lives(served):
    class Broken:
        def transcribe(self, audio, media):
            raise SpeechUnavailable("the speech model could not be loaded: disk")

    base = served(Broken())
    body = multipart("b0", b"abc", "audio/webm")
    status, answer = post(base, body, "multipart/form-data; boundary=b0")
    assert status == 503
    assert answer["error"].startswith("not available on this node:")
    assert "disk" in answer["error"]
    assert post(base, body, "multipart/form-data; boundary=b0")[0] == 503  # still answering


def test_an_unexpected_decoder_error_is_503_not_a_crash(served):
    class Crashes:
        def transcribe(self, audio, media):
            raise ValueError("bad frame")

    status, answer = post(
        served(Crashes()), multipart("b0", b"abc", "audio/wav"), "multipart/form-data; boundary=b0"
    )
    assert status == 503 and "bad frame" in answer["error"]


def test_only_loopback_is_ever_bound():
    for host in ("0.0.0.0", "", "192.168.1.5", "localhost"):
        with pytest.raises(ValueError, match=r"127\.0\.0\.1 only"):
            make_server(StandInTranscriber(), host=host, port=0)
    server = make_server(StandInTranscriber(), port=0)
    try:
        assert server.server_address[0] == "127.0.0.1"
        assert server.socket.family == socket.AF_INET
    finally:
        server.server_close()


def test_faster_whisper_missing_is_unavailable_not_an_import_error(monkeypatch):
    monkeypatch.setitem(__import__("sys").modules, "faster_whisper", None)
    with pytest.raises(SpeechUnavailable, match="not installed"):
        FasterWhisper().transcribe(b"abc", "audio/webm")


def test_the_launchd_plist_runs_as_the_role_account_with_a_cap_and_restart():
    plist = plistlib.loads(
        launchd_plist(
            "/opt/ragon/runtime/bin/python3", "/var/ragon/models", "/var/log/ragon", 1 << 30
        )
    )
    assert plist["UserName"] == "_ragon"
    assert plist["KeepAlive"] is True and plist["RunAtLoad"] is True
    assert plist["HardResourceLimits"]["ResidentSetSize"] == 1 << 30
    arguments = plist["ProgramArguments"]
    assert (
        arguments[0] == "/opt/ragon/runtime/bin/python3"
    )  # the packed runtime, not the system's (M4)
    assert arguments[1] == "-I"
    assert "dreamference.chat.speech_native" in arguments


def test_the_launchd_plist_refuses_relative_paths_and_a_zero_cap():
    with pytest.raises(ValueError, match="absolute"):
        launchd_plist("python3", "/m", "/l")
    with pytest.raises(ValueError, match="positive"):
        launchd_plist("/p", "/m", "/l", 0)


def test_linux_launch_arguments_are_unchanged():
    """DGX Spark and Linux AMD do not change (sidecars spec §4): the argv is pinned byte for byte."""
    assert SpeechSidecar.run_command() == [
        "docker", "run", "-d", *speech_native_log_options(), "--name", "dreamference-stt",
        "--restart", "unless-stopped", "--network", "dreamference-sidecars",
        "-p", "127.0.0.1:8100:8000",
        "-v", "dreamference-stt-cache:/home/ubuntu/.cache/huggingface",
        "ghcr.io/speaches-ai/speaches:latest-cpu",
    ]  # fmt: skip


def speech_native_log_options():
    from dreamference.config.container_log_options import ContainerLogOptions

    return ContainerLogOptions.args("speech")
