"""Gaps of 0.9.11 left by earlier rounds: adapter signature verify."""

import subprocess
from pathlib import Path

from dreamference.hardware import adapter_signature
from dreamference.hardware.adapter_signature import AdapterSignature


def test_keygen_on_windows_prefers_git_openssh(monkeypatch) -> None:
    monkeypatch.setattr(adapter_signature.os, "name", "nt")
    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: f"found:{name}")
    assert AdapterSignature.keygen_executable() == f"found:{adapter_signature.GIT_OPENSSH_KEYGEN}"


def test_keygen_on_windows_falls_back_to_path_and_none(monkeypatch) -> None:
    monkeypatch.setattr(adapter_signature.os, "name", "nt")
    monkeypatch.setattr(
        adapter_signature.shutil,
        "which",
        lambda name: "ssh-keygen.exe" if name == "ssh-keygen" else None,
    )
    assert AdapterSignature.keygen_executable() == "ssh-keygen.exe"
    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: None)
    assert AdapterSignature.keygen_executable() is None


def test_keygen_off_windows_ignores_the_git_path(monkeypatch) -> None:
    monkeypatch.setattr(adapter_signature.os, "name", "posix")
    seen: list[str] = []
    monkeypatch.setattr(adapter_signature.shutil, "which", lambda name: seen.append(name) or None)
    assert AdapterSignature.keygen_executable() is None
    assert seen == ["ssh-keygen"]


def test_problem_without_a_tool_or_signature(monkeypatch) -> None:
    monkeypatch.setattr(AdapterSignature, "keygen_executable", staticmethod(lambda: None))
    assert AdapterSignature.problem(b"x", b"sig") == adapter_signature.MISSING_TOOL
    monkeypatch.setattr(AdapterSignature, "keygen_executable", staticmethod(lambda: "k"))
    assert AdapterSignature.problem(b"x", b"  \n") == "manifest.json.sig is empty"


def test_problem_feeds_the_manifest_on_stdin_from_a_file(monkeypatch) -> None:
    monkeypatch.setattr(AdapterSignature, "keygen_executable", staticmethod(lambda: "k"))
    seen: dict = {}

    def fake_run(command, **kwargs):
        handle = kwargs["stdin"]
        seen["data"] = handle.read()
        seen["input"] = "input" in kwargs
        seen["signers"] = Path(command[command.index("-f") + 1]).read_bytes()
        return subprocess.CompletedProcess(command, 0, b"", b"")

    monkeypatch.setattr(adapter_signature.subprocess, "run", fake_run)
    assert AdapterSignature.problem(b"manifest-bytes", b"sig") is None
    assert seen["data"] == b"manifest-bytes"
    assert seen["input"] is False
    assert b"\r" not in seen["signers"]


def test_problem_reports_a_tool_that_cannot_run(monkeypatch) -> None:
    monkeypatch.setattr(AdapterSignature, "keygen_executable", staticmethod(lambda: "k"))

    def boom(command, **kwargs):
        raise subprocess.TimeoutExpired(command, 1)

    monkeypatch.setattr(adapter_signature.subprocess, "run", boom)
    assert "could not check the signature" in str(AdapterSignature.problem(b"x", b"sig"))
