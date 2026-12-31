"""Unit tests for `dreamference.runner.codex_runner`."""

import os
import subprocess

import pytest

from dreamference.config import DreamferenceConfig
from dreamference.node.service_key import ServiceKey
from dreamference.runner import CodexRunner
from dreamference.runner.codex_installer import CodexInstaller
from dreamference.runner.codex_runner import COMPAT_ENV, _say

DEFAULT_RUST_LOG = "codex_mcp=trace,codex_core=debug,codex_app_server=debug,info"
VLLM_HOST = "http://node-a.example.invalid:8000"


def test_public_exports_and_say_helper(capsys):
    assert COMPAT_ENV == "DREAMFERENCE_RAGON_COMPAT"
    _say("hello node-a")
    assert capsys.readouterr().out == "hello node-a\n"


def test_init_uses_provided_or_default_config():
    assert isinstance(CodexRunner().config, DreamferenceConfig)
    custom = DreamferenceConfig(vllm_host=VLLM_HOST, ragon_gmail=False)
    assert CodexRunner(config=custom).config is custom


def test_run_session_returns_one_when_install_fails(monkeypatch, capsys):
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: False))
    monkeypatch.setattr(
        CodexInstaller,
        "get_codex_executable",
        classmethod(lambda cls: pytest.fail("get_codex_executable should not run")),
    )
    assert CodexRunner().run_session() == 1
    assert capsys.readouterr().out == ""


def test_run_session_returns_one_when_executable_missing(monkeypatch, capsys):
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    assert CodexRunner().run_session() == 1
    out = capsys.readouterr().out
    assert "`ragon` is not built." in out
    assert "ragon-admin codex build" in out


@pytest.mark.parametrize(
    ("gmail", "agent_args", "prompt", "compat"),
    [
        (True, None, None, None),
        (False, ("--model", "local"), "", "off"),
        (True, ("--model", "local"), "inspect node-a", "claude"),
    ],
)
def test_run_session_builds_command_and_environment(
    monkeypatch, tmp_path, gmail, agent_args, prompt, compat
):
    ragon_bin = str(tmp_path / "ragon")
    exit_code = 0 if gmail else 7
    monkeypatch.delenv(COMPAT_ENV, raising=False)
    monkeypatch.delenv("RUST_LOG", raising=False)
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: ragon_bin))
    monkeypatch.setattr(
        ServiceKey,
        "apply",
        classmethod(
            lambda cls, env: env.__setitem__("RAGON_API_KEY", "key-example.invalid") or True
        ),
    )
    captured = {}
    monkeypatch.setattr(
        subprocess,
        "call",
        lambda cmd, env: captured.update(cmd=cmd, env=env) or exit_code,
    )
    cfg = DreamferenceConfig(vllm_host=VLLM_HOST, ragon_gmail=gmail)
    assert (
        CodexRunner(cfg).run_session(prompt=prompt, agent_args=agent_args, compat=compat)
        == exit_code
    )
    assert captured["cmd"] == [ragon_bin, *(agent_args or ()), *([prompt] if prompt else [])]
    env = captured["env"]
    assert env is not os.environ
    assert env["DREAMFERENCE_VLLM_HOST"] == VLLM_HOST
    assert env["DREAMFERENCE_RAGON_GMAIL"] == ("true" if gmail else "false")
    assert env["RAGON_API_KEY"] == "key-example.invalid"
    assert "RUST_LOG" not in env
    assert env.get(COMPAT_ENV) == compat


@pytest.mark.parametrize(
    ("preset_log", "expected_log"), [(None, DEFAULT_RUST_LOG), ("warn", "warn")]
)
def test_run_session_debug_and_oserror_handling(
    monkeypatch, capsys, tmp_path, preset_log, expected_log
):
    if preset_log is None:
        monkeypatch.delenv("RUST_LOG", raising=False)
    else:
        monkeypatch.setenv("RUST_LOG", preset_log)
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: str(tmp_path / "ragon"))
    )
    monkeypatch.setattr(CodexInstaller, "home_dir", classmethod(lambda cls: str(tmp_path)))
    monkeypatch.setattr(ServiceKey, "apply", classmethod(lambda cls, env: False))

    def raise_oserror(cmd, env):
        assert env["RUST_LOG"] == expected_log
        raise OSError("exec failed on node-a")

    monkeypatch.setattr(subprocess, "call", raise_oserror)
    cfg = DreamferenceConfig(vllm_host=VLLM_HOST, ragon_gmail=False)
    assert CodexRunner(cfg).run_session(debug=True) == 1
    out = capsys.readouterr().out
    assert f"RUST_LOG={expected_log}" in out
    assert str(tmp_path / "logs_2.sqlite") in out
    assert "ragon-admin logs mcp" in out
    assert "Failed to run ragon: exec failed on node-a" in out


@pytest.mark.parametrize("stale", ["ragon-code", "ragon-docs"])
def test_stale_code_index_is_not_reported_built(monkeypatch, capsys, tmp_path, stale):
    """`ragon-admin run` must build again after either index crate's source changes."""
    from dreamference.runner import codex_branded_builder as builder_module

    builder = builder_module.CodexBrandedBuilder
    install = tmp_path / "install"
    binaries = install / "bin"
    binaries.mkdir(parents=True)
    monkeypatch.setattr(builder_module, "INSTALL_DIR", str(install))
    monkeypatch.setattr(builder_module.sys, "platform", "linux")
    monkeypatch.setattr(builder, "has_source", classmethod(lambda cls: True))
    monkeypatch.setattr(builder, "is_current", classmethod(lambda cls: True))

    source_files = {}
    for prefix in ("WEB", "CODE", "DOCS"):
        crate = tmp_path / prefix.lower()
        crate.mkdir()
        source = crate / "lib.rs"
        source.write_text("// original source\n", encoding="utf-8")
        monkeypatch.setattr(builder_module, f"{prefix}_CRATE_DIR", str(crate))
        stamp = install / getattr(builder_module, f"{prefix}_BUILD_STAMP_NAME")
        stamp.write_text(builder.crate_key(str(crate)), encoding="utf-8")
        for name in getattr(builder_module, f"{prefix}_BIN_NAMES"):
            binary = binaries / (name + builder_module.EXE_SUFFIX)
            binary.touch()
            binary.chmod(0o755)
            source_files[name] = source

    assert CodexInstaller.is_installed()
    source_files[stale].write_text("// updated source\n", encoding="utf-8")
    built = []
    monkeypatch.setattr(
        builder_module.CodexBrandedBuilder,
        "build",
        classmethod(lambda cls, force=False: built.append(True) or True),
    )
    assert CodexInstaller.install_if_missing() is True
    assert built == [True], capsys.readouterr().out
