"""The macOS native speech-to-text sidecar (SC8): conformance with the Linux sidecar's interface.

A stand-in transcriber stands for the speech model; no network, no model, no Mac.
"""

import contextlib
import http.client
import json
import plistlib
import socket
import threading
import urllib.error
import urllib.parse
import urllib.request

import pytest

from dreamference.chat import speech_native
from dreamference.chat.sidecar_http_server import SidecarHTTPServer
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


def _form(boundary: str, fields: dict[str, str], audio: bytes | None = None) -> bytes:
    body = b""
    for name, value in fields.items():
        body += f'--{boundary}\r\nContent-Disposition: form-data; name="{name}"\r\n\r\n{value}\r\n'.encode()
    if audio is not None:
        body += (
            (
                f'--{boundary}\r\nContent-Disposition: form-data; name="file"; filename="s.wav"\r\n'
                "Content-Type: audio/wav\r\n\r\n"
            ).encode()
            + audio
            + b"\r\n"
        )
    return body + f"--{boundary}--\r\n".encode()


def test_a_missing_form_is_422_with_the_sc11_detail_list(served):
    """SC11 "missing form": 422 and {"detail": [{loc, type, msg}]} naming file and model."""
    status, answer = post(served(StandInTranscriber()), b"{}", "application/json")
    assert status == 422
    assert "error" not in answer
    assert all(set(item) >= {"loc", "type", "msg"} for item in answer["detail"])
    assert {item["loc"][-1] for item in answer["detail"]} == {"file", "model"}


def test_a_form_without_the_file_part_is_422_naming_it(served):
    body = _form("b0", {"model": "x"})
    status, answer = post(served(StandInTranscriber()), body, "multipart/form-data; boundary=b0")
    assert status == 422
    assert [item["loc"][-1] for item in answer["detail"]] == ["file"]


def test_an_empty_recording_is_415_with_the_sc11_detail(served):
    """SC11 "empty file": 415 and the Linux sidecar's detail string."""
    body = multipart("b0", b"", "audio/wav")
    status, answer = post(served(StandInTranscriber()), body, "multipart/form-data; boundary=b0")
    assert status == 415
    assert answer == {"detail": "Failed to decode audio. The provided file type is not supported."}


class _Recorder:
    def __init__(self):
        self.prompts = []

    def transcribe(self, audio, media, prompt=None):
        self.prompts.append(prompt)
        return "ok"


def test_the_dictionary_prompt_reaches_the_transcriber(served):
    """Desktop's `prompt` field (desktop/electron/src/voice.ts) must become Whisper's initial_prompt."""
    recorder = _Recorder()
    body = _form("b0", {"model": "x", "prompt": "Ragon, Kubernetes"}, b"RIFFabc")
    status, _ = post(served(recorder), body, "multipart/form-data; boundary=b0")
    assert status == 200
    assert recorder.prompts == ["Ragon, Kubernetes"]
    post(served(recorder), multipart("b1", b"abc", "audio/wav"), "multipart/form-data; boundary=b1")
    assert recorder.prompts[-1] in (None, "")


def test_faster_whisper_passes_the_prompt_as_initial_prompt(tmp_path, monkeypatch):
    monkeypatch.setattr(FasterWhisper, "_validate_recording", staticmethod(lambda _: None))
    seen = {}

    class Model:
        def transcribe(self, path, **kwargs):
            seen.update(kwargs)
            return [], None

    fw = FasterWhisper(model_dir=str(tmp_path))
    fw._model = Model()
    fw.transcribe(b"x", "audio/wav", prompt="Ragon")
    assert seen == {"initial_prompt": "Ragon"}
    seen.clear()
    fw.transcribe(b"x", "audio/wav")
    assert seen.get("initial_prompt") in (None, "")


def test_damaged_recording_reports_undecodable_audio(served):
    av = pytest.importorskip("av")

    class DecoderOnlyModel:
        def transcribe(self, recording, **kwargs):
            with av.open(recording) as container:
                next(container.decode(audio=0))
            raise RuntimeError("inference should not receive the damaged recording")

    model = FasterWhisper()
    model._model = DecoderOnlyModel()
    damaged = b"RIFF\x24\x00\x00\x00WAVEfmt "
    status, answer = post(
        served(model),
        multipart("b0", damaged, "audio/wav"),
        "multipart/form-data; boundary=b0",
    )
    assert (status, answer) == (415, {"detail": speech_native.UNDECODABLE_DETAIL})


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
        "-e", "VLLM_NO_USAGE_STATS=1", "-e", "DO_NOT_TRACK=1",
        "ghcr.io/speaches-ai/speaches:latest-cpu",
    ]  # fmt: skip


def speech_native_log_options():
    from dreamference.config.container_log_options import ContainerLogOptions

    return ContainerLogOptions.args("speech")


def test_cache_miss_never_enters_model_loader(served, monkeypatch, tmp_path):
    import sys
    import types

    original_connect = socket.socket.connect

    def loopback_only(sock, address):
        assert address[0] == speech_native.LOOPBACK, "external network access"
        return original_connect(sock, address)

    monkeypatch.setattr(socket.socket, "connect", loopback_only)

    def unexpected(*args, **kwargs):
        pytest.fail("the loader received a cache miss")

    monkeypatch.setitem(
        sys.modules, "faster_whisper", types.SimpleNamespace(WhisperModel=unexpected)
    )
    base = served(FasterWhisper(model_dir=str(tmp_path)))
    code, response = post(
        base, multipart("x", b"sample", "audio/webm"), "multipart/form-data; boundary=x"
    )
    assert code == 503 and "local" in response["error"]


def test_local_model_is_initialized_once(monkeypatch, tmp_path):
    import sys
    import types
    from concurrent.futures import ThreadPoolExecutor

    monkeypatch.setattr(FasterWhisper, "_validate_recording", staticmethod(lambda _: None))
    for name in ("model.bin", "config.json", "tokenizer.json"):
        (tmp_path / name).write_bytes(b"fixture")
    entered, overlapping, duplicate = threading.Event(), threading.Event(), threading.Event()
    calls = []

    def loader(path, **options):
        calls.append((path, options))
        entered.set()
        assert overlapping.wait(2)
        if len(calls) > 1:
            duplicate.set()
        else:
            duplicate.wait(0.25)
        return types.SimpleNamespace(transcribe=lambda _: ([], None))

    monkeypatch.setitem(sys.modules, "faster_whisper", types.SimpleNamespace(WhisperModel=loader))
    model = FasterWhisper(model_dir=str(tmp_path))

    def second():
        assert entered.wait(2)
        overlapping.set()
        return model.transcribe(b"two", "audio/webm")

    with ThreadPoolExecutor(max_workers=2) as pool:
        first, other = pool.submit(model.transcribe, b"one", "audio/webm"), pool.submit(second)
        assert first.result(timeout=3) == other.result(timeout=3) == ""
    assert calls == [
        (str(tmp_path), {"device": "cpu", "compute_type": "int8", "local_files_only": True})
    ]


def test_busy_speech_server_refuses_second_upload(served):
    entered, release = threading.Event(), threading.Event()
    calls = []

    class Blocking:
        def transcribe(self, audio, media):
            calls.append(audio)
            if len(calls) == 1:
                entered.set()
                assert release.wait(5)
            return "text"

    base = served(Blocking())
    media = "multipart/form-data; boundary=x"
    results = []
    first = threading.Thread(
        target=lambda: results.append(post(base, multipart("x", b"one", "audio/webm"), media))
    )
    first.start()
    try:
        assert entered.wait(2)
        code, _ = post(base, multipart("x", b"two", "audio/webm"), media)
        assert code == 503
    finally:
        release.set()
        first.join(3)
    assert calls == [b"one"] and results == [(200, {"text": "text"})]


def test_oversized_transcript_returns_unavailable(served, monkeypatch):
    from types import SimpleNamespace

    from dreamference.chat import speech_faster_whisper

    monkeypatch.setattr(speech_faster_whisper, "MAX_TRANSCRIPT_CHARS", 3)
    monkeypatch.setattr(FasterWhisper, "_validate_recording", staticmethod(lambda _: None))
    model = FasterWhisper()
    model._model = SimpleNamespace(transcribe=lambda _: ([SimpleNamespace(text="long")], None))
    code, response = post(
        served(model), multipart("x", b"a", "audio/webm"), "multipart/form-data; boundary=x"
    )
    assert code == 503 and "text" not in response


def test_upload_requires_one_bounded_length(served, monkeypatch):
    from unittest.mock import Mock

    model = Mock()
    base = served(model)
    monkeypatch.setattr(speech_native, "MAX_UPLOAD_BYTES", 1)
    # The chunked request stops after its headers: the server refuses on them and closes without
    # reading, so a chunk still under way would make the client see a broken pipe, not the answer.
    for header, body, expected in [
        (("Content-Length", "2"), b"ab", 413),
        (("Transfer-Encoding", "chunked"), None, 400),
    ]:
        connection = http.client.HTTPConnection(base.removeprefix("http://"), timeout=2)
        connection.putrequest("POST", "/v1/audio/transcriptions")
        connection.putheader(*header)
        connection.endheaders(body)
        assert connection.getresponse().status == expected
        connection.close()
    model.transcribe.assert_not_called()


def test_local_bundle_needs_its_own_tokenizer(tmp_path, monkeypatch):
    import sys
    from types import SimpleNamespace
    from unittest.mock import Mock

    root = tmp_path / "weights"
    root.mkdir()
    for name in ("model.bin", "config.json"):
        (root / name).touch()
    external = tmp_path / "other-tokenizer"
    external.touch()
    (root / "tokenizer.json").symlink_to(external)
    loader = Mock()
    monkeypatch.setitem(sys.modules, "faster_whisper", SimpleNamespace(WhisperModel=loader))
    with pytest.raises(SpeechUnavailable, match="tokenizer"):
        FasterWhisper(model_dir=str(root)).transcribe(b"sample", "audio/webm")
    loader.assert_not_called()


def test_existing_local_snapshot_can_be_opened(tmp_path, monkeypatch):
    import sys
    from types import SimpleNamespace
    from unittest.mock import Mock

    snapshot = tmp_path / "snapshots" / "fixture"
    snapshot.mkdir(parents=True)
    for name in ("model.bin", "config.json", "tokenizer.json"):
        (snapshot / name).touch()
    loader = Mock(return_value=SimpleNamespace(transcribe=lambda _: ([], None)))
    lookup = Mock(return_value=str(snapshot / "model.bin"))
    monkeypatch.setitem(sys.modules, "faster_whisper", SimpleNamespace(WhisperModel=loader))
    monkeypatch.setitem(
        sys.modules, "huggingface_hub", SimpleNamespace(try_to_load_from_cache=lookup)
    )
    monkeypatch.setattr(FasterWhisper, "_validate_recording", staticmethod(lambda _: None))
    assert FasterWhisper(model_dir=str(tmp_path)).transcribe(b"sample", "audio/webm") == ""
    lookup.assert_called_once_with(STT_MODEL, "model.bin", cache_dir=str(tmp_path))
    loader.assert_called_once_with(
        str(snapshot), device="cpu", compute_type="int8", local_files_only=True
    )


def test_an_unsupported_method_is_answered_with_its_body_read(served, monkeypatch):
    """A close with the body unread resets the connection, and the client loses the 501 (#3821)."""
    unread, closed = [], threading.Event()
    close = SidecarHTTPServer.shutdown_request

    def look(server, request):
        request.settimeout(0)
        try:
            unread.append(len(request.recv(1, socket.MSG_PEEK)))
        except BlockingIOError:
            unread.append(0)
        close(server, request)
        closed.set()

    monkeypatch.setattr(SidecarHTTPServer, "shutdown_request", look)
    address = urllib.parse.urlsplit(served(StandInTranscriber()))
    body = b"x" * 1_000_000
    answer = b""
    with (
        socket.create_connection((address.hostname, address.port), timeout=10) as client,
        contextlib.suppress(ConnectionError),
    ):
        client.sendall(b"PUT / HTTP/1.1\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
        while chunk := client.recv(4096):
            answer += chunk
    assert closed.wait(5)
    assert unread == [0]
    assert b" 501 " in answer.split(b"\r\n", 1)[0]
