"""The release's check that the packaged Windows engine zip serves a completion.

A small Python server stands in for `ragon-serve.exe` inside a real zip; the check unpacks, starts,
asks and stops it as it does the engine. Every fault the check exists for has its failing case.
"""

from __future__ import annotations

import hashlib
import importlib.util
import subprocess
import sys
import zipfile
from pathlib import Path
from typing import Any

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "ci" / "windows_engine_zip_check.py"
QUESTION = "What is 17 * 3? Reply with only the number."
DLL_NOT_FOUND = 0xC0000135
# `os._exit` takes a signed 32-bit number, on Windows too: the loader's code as such a number.
DLL_NOT_FOUND_SIGNED = DLL_NOT_FOUND - (1 << 32)
WRONG_REPLIES = {
    "wrong": "The answer is 151.",
    "negative": "-51",
    "fraction": "51.5",
    "changed-its-mind": "I considered 51. My final answer is 50.",
    "two-numbers": "51 50",
    "empty": None,
}

SERVER = """
import http.server, json, os, sys, time
FAULT = {fault!r}
if FAULT == "exit":
    print("refused to start: too little memory", flush=True)
    os._exit(3)
if FAULT == "loader":
    os._exit({loader})
if FAULT == "never-ready":
    time.sleep(600)
args = dict(zip(sys.argv[1::2], sys.argv[2::2]))
assert os.path.isfile(os.path.join(args["--model"], "config.json"))
assert os.path.isfile("runtime.dll"), "not started in the unpacked folder"
assert not [v for v in ("HIP_PATH", "ROCM_PATH") if v in os.environ], "an SDK is visible"
assert "sdk-bin" not in os.environ["PATH"], "PATH was not cut"

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def reply(self, status, body):
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        self.reply(200, b"ok")
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert request["messages"][0]["content"].startswith("What is 17 * 3?")
        if FAULT == "hang":
            time.sleep(600)
        if FAULT == "crash":
            os._exit(9)
        if FAULT == "http":
            return self.reply(503, b"host_memory_low")
        text = {replies!r}.get(FAULT, "51\\n")
        self.reply(200, json.dumps({{"choices": [{{"message": {{"content": text}}}}]}}).encode())

http.server.ThreadingHTTPServer((args["--host"], int(args["--port"])), Handler).serve_forever()
"""


def load() -> Any:
    spec = importlib.util.spec_from_file_location("windows_engine_zip_check", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Harness:
    """The check with the stand-in run by this Python, and every server it started."""

    def __init__(self, tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
        self.module = load()
        self.tmp_path = tmp_path
        self.started: list[subprocess.Popen[bytes]] = []
        self.model = tmp_path / "model"
        self.model.mkdir()
        (self.model / "config.json").write_text("{}", encoding="utf-8")
        (self.model / "model-00001-of-00001.safetensors").write_bytes(b"weights")
        real = subprocess.Popen

        def popen(command: list[str], **options: Any) -> subprocess.Popen[bytes]:
            process = real([sys.executable, *command], **options)
            poll = process.poll

            def whole_code() -> int | None:
                # A POSIX exit code keeps 8 bits: give the loader's code back whole.
                code = poll()
                return DLL_NOT_FOUND if code == DLL_NOT_FOUND & 0xFF else code

            monkeypatch.setattr(process, "poll", whole_code)
            self.started.append(process)
            return process

        monkeypatch.setattr(self.module.subprocess, "Popen", popen)
        monkeypatch.setattr(self.module, "POLL_S", 0.05)
        monkeypatch.setenv("HIP_PATH", "C:\\TheRock")
        monkeypatch.setenv("ROCM_PATH", "C:\\TheRock")
        monkeypatch.setenv("PATH", "sdk-bin")

    @staticmethod
    def server(fault: str) -> str:
        return SERVER.format(fault=fault, loader=DLL_NOT_FOUND_SIGNED, replies=WRONG_REPLIES)

    def zip(self, fault: str = "", *, leave_out: str = "", change: str = "") -> Path:
        files = {
            "ragon-serve.exe": self.server(fault).encode(),
            "runtime.dll": b"dll",
        }
        lines = [f"{hashlib.sha256(data).hexdigest()}  {name}" for name, data in files.items()]
        path = self.tmp_path / "ragon-engine-0.0.0-windows-gfx1151.zip"
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr("ENGINE-MANIFEST.txt", "\n".join(["ragon-engine", "", *lines, ""]))
            for name, data in files.items():
                if name != leave_out:
                    archive.writestr(name, b"other" if name == change else data)
        return path

    def run(self, zip_path: Path) -> int:
        code: int = self.module.main([str(zip_path), str(self.model)])
        return code

    def assert_stopped(self) -> None:
        assert len(self.started) == 1
        assert self.started[0].returncode is not None


@pytest.fixture
def harness(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Any:
    found = Harness(tmp_path, monkeypatch)
    yield found
    for process in found.started:
        process.kill()
        process.wait()


def test_a_zip_that_serves_passes_and_its_server_is_stopped(harness, capsys):
    assert harness.run(harness.zip()) == 0
    assert "answered '51'" in capsys.readouterr().out
    harness.assert_stopped()


@pytest.mark.parametrize(
    ("fault", "reason"),
    [
        ("loader", "did not load: a DLL was not found before it was ready"),
        ("exit", "ended with exit code 3 before it was ready"),
        *(
            (fault, f"wrong answer to {QUESTION!r}: {reply or ''!r}")
            for fault, reply in WRONG_REPLIES.items()
        ),
        ("http", "HTTP 503 host_memory_low"),
        ("crash", "the completion failed"),
    ],
)
def test_a_server_that_fails_fails_the_check_and_is_stopped(harness, capsys, fault, reason):
    assert harness.run(harness.zip(fault)) == 1
    out = capsys.readouterr().out
    assert "::error::ragon-engine-0.0.0-windows-gfx1151.zip: " in out
    assert reason in out
    if fault == "exit":
        assert "refused to start: too little memory" in out
    harness.assert_stopped()


def test_a_time_limit_that_cannot_be_set_fails_and_leaves_no_server(harness, monkeypatch, capsys):
    def no_thread(timer: Any) -> None:
        assert harness.started[0].returncode is None, "the server must be running at this point"
        raise RuntimeError("can't start new thread")

    monkeypatch.setattr(harness.module.threading.Timer, "start", no_thread)
    assert harness.run(harness.zip()) == 1
    assert "the time limit could not be set: can't start new thread" in capsys.readouterr().out
    harness.assert_stopped()


def test_the_missing_dll_stand_in_ends_with_the_loaders_code_as_on_windows():
    # Windows keeps all 32 bits of the code and POSIX the low 8; an unsigned code raises instead.
    run = "import http.server, os, sys; os.name = 'nt'; exec(sys.argv[1])"
    ended = subprocess.run(
        [sys.executable, "-c", run, Harness.server("loader")], capture_output=True, check=False
    )
    assert ended.stderr == b""
    kept = 0xFFFFFFFF if sys.platform == "win32" else 0xFF
    assert ended.returncode == DLL_NOT_FOUND & kept


@pytest.mark.parametrize(("fault", "stage"), [("never-ready", "starting"), ("hang", "answering")])
def test_a_server_that_hangs_is_ended_at_the_limit(harness, monkeypatch, capsys, fault, stage):
    monkeypatch.setattr(harness.module, "LIMIT_S", 3.0)
    assert harness.run(harness.zip(fault)) == 1
    assert f"no answer within 3 s: still {stage}" in capsys.readouterr().out
    harness.assert_stopped()


@pytest.mark.parametrize(
    ("options", "reason"),
    [
        ({"leave_out": "runtime.dll"}, "runtime.dll is missing from the zip"),
        ({"leave_out": "ragon-serve.exe"}, "ragon-serve.exe is missing from the zip"),
        ({"change": "runtime.dll"}, "runtime.dll is not the file the manifest names"),
    ],
)
def test_a_zip_without_its_files_fails_before_anything_starts(harness, capsys, options, reason):
    assert harness.run(harness.zip(**options)) == 1
    assert reason in capsys.readouterr().out
    assert harness.started == []


def test_a_broken_zip_fails(harness, capsys):
    broken = harness.tmp_path / "broken.zip"
    broken.write_bytes(b"not a zip")
    assert harness.run(broken) == 1
    assert "cannot be unpacked" in capsys.readouterr().out


def test_an_executable_windows_refuses_fails(harness, monkeypatch, capsys):
    def refuse(*args: Any, **options: Any) -> None:
        raise OSError("not a valid Win32 application")

    monkeypatch.setattr(harness.module.subprocess, "Popen", refuse)
    assert harness.run(harness.zip()) == 1
    assert "did not start: not a valid Win32 application" in capsys.readouterr().out


@pytest.mark.parametrize("missing", ["folder", "config.json", "weights", "access"])
def test_a_model_that_is_not_staged_fails_with_one_line_that_says_what_to_stage_and_where(
    harness, monkeypatch, capsys, missing
):
    zip_path = harness.zip()
    if missing == "folder":
        harness.model = harness.tmp_path / "Qwen3.8-27B-NVFP4"
    elif missing == "config.json":
        (harness.model / "config.json").unlink()
    elif missing == "weights":
        (harness.model / "model-00001-of-00001.safetensors").unlink()
    else:

        def denied(path: Path) -> bool:
            raise PermissionError(13, "Access is denied", str(path))

        monkeypatch.setattr(Path, "is_file", denied)
    assert harness.run(zip_path) == 1
    lines = capsys.readouterr().out.splitlines()
    assert len(lines) == 1
    assert lines[0].startswith(f"::error::{zip_path.name}: the check's model is not staged: ")
    assert f"copy the {harness.model.name} checkpoint" in lines[0]
    assert f" to {harness.model} on this machine" in lines[0]
    assert harness.started == []


@pytest.mark.parametrize("code", [DLL_NOT_FOUND, DLL_NOT_FOUND_SIGNED])
def test_the_loader_codes_are_named_signed_and_unsigned(code):
    assert "a DLL was not found" in load().exit_reason(code)
