
import pytest

from dreamference.config import DreamferenceConfig
from dreamference.vllm_server import VLLMServerManager


@pytest.fixture(autouse=True)
def _no_served_models(monkeypatch):
    # No server answers /v1/models here; a test that wants one stubs it on its own.
    monkeypatch.setattr(VLLMServerManager, "get_models", lambda self, timeout=2.0: [])


def test_codex_runner_hands_arguments_and_host_to_ragon(tmp_path, monkeypatch):
    # Session setup lives in the Rust launcher now (ragon-rs/, with its own tests for the TOML
    # scoping rule and the local-model options); the Python side only builds and hands over.
    # Arguments go through verbatim, the prompt is Codex's positional PROMPT, and the vLLM host
    # travels in the environment variable the launcher reads first.
    from dreamference.config import DreamferenceConfig
    from dreamference.runner import CodexInstaller, CodexRunner

    runner = CodexRunner(
        config=DreamferenceConfig(
            config_file=str(tmp_path / "d.toml"), vllm_host="http://gb10:9000"
        )
    )
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/opt/ragon")
    )
    calls = []
    monkeypatch.setattr("subprocess.call", lambda cmd, env=None, **k: calls.append((cmd, env)) or 0)

    runner.run_session(agent_args=["exec", "--json", "do it"])
    runner.run_session(prompt="fix the tests")

    (forwarded, env), (prompted, _) = calls
    assert forwarded == ["/opt/ragon", "exec", "--json", "do it"]
    assert prompted == ["/opt/ragon", "fix the tests"]
    assert env["DREAMFERENCE_VLLM_HOST"] == "http://gb10:9000"


def test_codex_runner_passes_the_compatibility_mode_in_the_launchers_variable(
    tmp_path, monkeypatch
):
    """`ragon-admin run --compat claude` sets DREAMFERENCE_RAGON_COMPAT for that session only."""
    from dreamference.runner import CodexInstaller, CodexRunner

    runner = CodexRunner(config=DreamferenceConfig(config_file=str(tmp_path / "d.toml")))
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/opt/ragon")
    )
    monkeypatch.delenv("DREAMFERENCE_RAGON_COMPAT", raising=False)
    calls = []
    monkeypatch.setattr("subprocess.call", lambda cmd, env=None, **k: calls.append(env) or 0)

    assert runner.run_session(prompt="fix it", compat="claude") == 0
    assert runner.run_session(prompt="fix it") == 0
    assert calls[0]["DREAMFERENCE_RAGON_COMPAT"] == "claude"
    assert "DREAMFERENCE_RAGON_COMPAT" not in calls[1]
    assert len(calls) == 2


def test_codex_runner_exits_1_without_a_spawn_when_ragon_cannot_be_had(
    tmp_path, monkeypatch, capsys
):
    # A failed build, or no built binary, ends the session: nothing on PATH stands in for `ragon`.
    from dreamference.runner import CodexInstaller, CodexRunner

    runner = CodexRunner(config=DreamferenceConfig(config_file=str(tmp_path / "d.toml")))
    monkeypatch.setattr("subprocess.call", lambda *a, **k: pytest.fail("nothing may start"))

    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: False))
    assert runner.run_session(prompt="fix it") == 1

    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(CodexInstaller, "get_codex_executable", classmethod(lambda cls: None))
    assert runner.run_session(prompt="fix it") == 1
    assert "`ragon` is not built" in capsys.readouterr().out


def test_codex_runner_exits_1_when_ragon_cannot_be_started(tmp_path, monkeypatch, capsys):
    from dreamference.runner import CodexInstaller, CodexRunner

    runner = CodexRunner(config=DreamferenceConfig(config_file=str(tmp_path / "d.toml")))
    monkeypatch.setattr(CodexInstaller, "install_if_missing", classmethod(lambda cls: True))
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/opt/ragon")
    )

    def refuse(cmd, env=None, **kwargs):
        raise PermissionError(13, "Permission denied", cmd[0])

    monkeypatch.setattr("subprocess.call", refuse)
    assert runner.run_session(prompt="fix it") == 1
    assert "Failed to run ragon" in capsys.readouterr().out
