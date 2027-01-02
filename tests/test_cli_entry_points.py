"""`ragon-admin` entry point.

`ragon`, the terminal agent, is the Rust binary (see ragon-rs/ and
tests/test_codex_branded_builder.py); there is no Python entry point of that name, and no `ragon-
admin chat` either.
"""

import io
import os
import pathlib
import subprocess
import sys
from unittest.mock import patch

import pytest

from dreamference.cli import main
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.dreamference_config import DreamferenceConfig


def test_ragon_admin_still_reads_sys_argv():
    with patch.object(DreamferenceCLIController, "run_cli") as run_cli:
        main()
    run_cli.assert_called_once_with(None, log_startup=True)


def test_windows_output_to_a_pipe_is_utf8(monkeypatch):
    """Bug #1379: redirected output on Windows is cp1252, which has no emoji."""
    out, err = (io.TextIOWrapper(io.BytesIO(), encoding="cp1252") for _ in range(2))

    def command(*_args, **_kwargs):
        print("❌ refused")
        print("✅ paired", file=sys.stderr)

    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(sys, "stdout", out)
    monkeypatch.setattr(sys, "stderr", err)
    with patch.object(DreamferenceCLIController, "run_cli", side_effect=command):
        main()
    for stream, said in ((out, "❌ refused"), (err, "✅ paired")):
        stream.flush()
        assert stream.buffer.getvalue().decode("utf-8").strip() == said


def test_output_elsewhere_keeps_the_encoding_of_the_locale(monkeypatch):
    out = io.TextIOWrapper(io.BytesIO(), encoding="iso-8859-1")
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(sys, "stdout", out)
    with patch.object(DreamferenceCLIController, "run_cli"):
        main()
    assert out.encoding == "iso-8859-1"


def test_node_authorize_says_its_refusal_through_a_pipe(tmp_path):
    """The real command, its output captured as it is over SSH (bug #1379)."""
    env = {k: v for k, v in os.environ.items() if k not in ("PYTHONUTF8", "PYTHONIOENCODING")}
    done = subprocess.run(
        [
            sys.executable,
            "-c",
            "from dreamference.cli import main; main(['node', 'authorize'])",
        ],
        input=b"notakey\n",
        env={**env, "HOME": str(tmp_path), "USERPROFILE": str(tmp_path)},
        cwd=pathlib.Path(__file__).resolve().parents[1],
        capture_output=True,
        check=False,
        timeout=60,
    )
    said = (done.stdout + done.stderr).decode("utf-8")
    assert "❌" in said
    assert "Traceback" not in said
    assert done.returncode == 1


def test_there_is_no_python_ragon_entry_point():
    import dreamference.cli as cli

    assert not hasattr(cli, "ragon_main")
    assert "ragon=" not in pathlib.Path("setup.py").open(encoding="utf-8").read()  # noqa: SIM115


def test_unknown_arguments_are_rejected(capsys):
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["status", "--bogus"])
    assert "unrecognized arguments: --bogus" in capsys.readouterr().err


def test_a_command_group_without_a_subcommand_prints_its_help(capsys):
    # These used to match no dispatch branch and exit 0 having printed nothing (desktop and
    # the web chat's group hit a NameError instead).
    # `diffusion-model` is absent while diffusion is switched off (tests/test_diffusion_switched_off.py).
    for group in (
        "server",
        "clear",
        "model",
        "main-model",
        "desktop",
        "images",
        "voice",
        "adapter",
    ):
        with pytest.raises(SystemExit) as exit_info:
            DreamferenceCLIController.run_cli([group])
        assert exit_info.value.code == 1, group
        assert f"usage: ragon-admin {group}" in capsys.readouterr().out, group


def test_model_list_runs(capsys):
    # A `from rich.table import Table` inside another branch of run_cli made `Table` local to the
    # whole function, so `model list` failed with UnboundLocalError before printing anything.
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(["model", "list"])
    assert exit_info.value.code == 0
    assert "Available Ragon Models" in capsys.readouterr().out


def test_audit_egress_docs_takes_json_and_refuses_a_prompt(capsys):
    # `--docs` used to drop `--prompt` and `--json` silently: `--json` now writes its result, and
    # `--prompt`, which no part of that scenario could use, is refused.
    from dreamference.audit import DocsEgressAudit, EgressAudit

    with (
        patch.object(DocsEgressAudit, "run", return_value=0) as docs_run,
        patch.object(EgressAudit, "run", side_effect=AssertionError("not the session audit")),
    ):
        with pytest.raises(SystemExit) as exit_info:
            DreamferenceCLIController.run_cli(["audit", "egress", "--docs", "--json"])
        assert exit_info.value.code == 0
        docs_run.assert_called_once_with(ragon_docs=None, write_json=True)
        docs_run.reset_mock()
        with pytest.raises(SystemExit) as exit_info:
            DreamferenceCLIController.run_cli(["audit", "egress", "--docs", "--prompt", "hello"])
        assert exit_info.value.code == 2
        docs_run.assert_not_called()
        assert "--prompt has no effect with --docs" in capsys.readouterr().out


def test_logs_mcp_prints_its_heading_without_markup(tmp_path, capsys):
    # The heading went through the builtin print with rich markup, which printed `[bold]` as is.
    import sqlite3

    from dreamference.runner import CodexInstaller

    with sqlite3.connect(tmp_path / "logs_2.sqlite") as conn:
        conn.execute("CREATE TABLE logs (message TEXT)")
        conn.execute(
            "INSERT INTO logs VALUES ('mcp{server_name=search} Service initialized as client')"
        )
    conn.close()
    with (
        patch.object(CodexInstaller, "home_dir", return_value=str(tmp_path)),
        pytest.raises(SystemExit) as exit_info,
    ):
        DreamferenceCLIController.run_cli(["logs", "mcp"])
    assert exit_info.value.code == 0
    out = capsys.readouterr().out
    assert "MCP server lifecycle (most recent first)" in out and "[bold]" not in out
    assert "search" in out and "Service initialized as client" in out


def test_server_start_exits_with_an_error_when_the_server_stopped_before_it_answered(
    monkeypatch, capsys
):
    # The failure was printed and `server start` still exited 0, so a script went on to use a
    # server that was not there.
    from dreamference.chat.google_service import GoogleService
    from dreamference.chat.image_search_sidecar import ImageSearchSidecar
    from dreamference.chat.speech_sidecar import SpeechSidecar
    from dreamference.cli import dreamference_cli_controller as controller
    from dreamference.node import NodeAdvertiser
    from dreamference.vllm_server import DiffusionServerManager, VLLMServerManager

    class Monitor:
        server_ready = False
        fatal = None

        def start(self):
            pass

        def stop(self):
            pass

    stopped = []
    for sidecar in (GoogleService, SpeechSidecar):
        monkeypatch.setattr(sidecar, "ensure_on_node", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(
        ImageSearchSidecar, "ensure_on_node", classmethod(lambda cls, *a, **k: None)
    )
    monkeypatch.setattr(
        NodeAdvertiser, "on_server_starting", classmethod(lambda cls, *a, **k: None)
    )
    monkeypatch.setattr(
        NodeAdvertiser, "on_server_stopped", classmethod(lambda cls, *a, **k: stopped.append(True))
    )
    monkeypatch.setattr(controller, "create_model_loading_monitor", lambda *a, **k: Monitor())
    # The container ran and its log stream ended without the server answering.
    monkeypatch.setattr(VLLMServerManager, "start_server", lambda self, **_: None)
    monkeypatch.setattr(
        DiffusionServerManager, "remove_leftover", classmethod(lambda cls, port=8001: None)
    )
    with pytest.raises(SystemExit) as exit_info:
        DreamferenceCLIController.run_cli(
            ["server", "start", "--no-diffusion", "--engine", "ragon"]
        )
    assert exit_info.value.code == 1 and stopped == [True]
    assert "The model server stopped before it answered" in capsys.readouterr().out


def test_codex_stop_reports_a_daemon_that_did_not_stop(capsys):
    # The stop command's exit code was ignored: "stopped" was printed and the command exited 0.
    import subprocess

    from dreamference.runner import CodexInstaller

    with (
        patch.object(CodexInstaller, "install_if_missing", return_value=True),
        patch.object(CodexInstaller, "get_codex_executable", return_value="/opt/ragon/bin/ragon"),
        patch.object(subprocess, "call", return_value=3) as call,
        pytest.raises(SystemExit) as exit_info,
    ):
        DreamferenceCLIController.run_cli(["codex", "stop"])
    call.assert_called_once_with(["/opt/ragon/bin/ragon", "app-server", "daemon", "stop"])
    assert exit_info.value.code == 3
    assert "daemon stopped" not in capsys.readouterr().out


def test_a_global_hf_token_reaches_the_subcommands_that_also_take_one():
    # Each subcommand's own --hf-token defaulted to None, which overwrote the token given before
    # the subcommand: `ragon-admin --hf-token T server start` started anonymously.
    parser = DreamferenceCLIController.build_parser()
    for command in (["init"], ["server", "start"], ["adapter", "install", "rust", "--repo", "o/r"]):
        assert parser.parse_args(["--hf-token", "T", *command]).hf_token == "T", command
        assert parser.parse_args([*command, "--hf-token", "U"]).hf_token == "U", command
        assert parser.parse_args(command).hf_token is None, command
    assert parser.parse_args(["--hf-token", "T", "run", "hello"]).hf_token == "T"


def _inspect_main_model(monkeypatch, capsys, model: str) -> tuple[str, list]:
    """Runs `main-model inspect` with every probe failing and Hugging Face answering 404.

    Returns what it printed and the commands it ran, none of them for real.
    """
    import subprocess
    from unittest.mock import MagicMock

    import pytest
    import requests

    session = MagicMock()
    session.get.return_value.status_code = 200
    session.get.return_value.json.return_value = {"data": [{"id": model}]}
    session.post.side_effect = requests.ConnectionError("down")
    monkeypatch.setattr(requests, "Session", lambda: session)
    monkeypatch.setattr(requests, "get", lambda *a, **k: MagicMock(status_code=404))
    runs: list = []

    def run(cmd, **kwargs):
        runs.append((cmd, kwargs))
        return subprocess.CompletedProcess(cmd, 1, "", "")

    monkeypatch.setattr(subprocess, "run", run)
    with pytest.raises(SystemExit):
        DreamferenceCLIController.run_cli(["main-model", "inspect"])
    return capsys.readouterr().out, runs


def test_main_model_inspect_gives_nvidia_smi_a_timeout(monkeypatch, capsys):
    # A wedged driver makes nvidia-smi hang; inspect waited with it for ever.
    _, runs = _inspect_main_model(monkeypatch, capsys, "org/m")
    smi = [kwargs for cmd, kwargs in runs if cmd[0] == "nvidia-smi"]
    assert smi and all(kwargs.get("timeout") for kwargs in smi)


def test_main_model_inspect_guesses_moe_from_the_name_when_hugging_face_has_no_config(
    monkeypatch, capsys
):
    # The name heuristic ran only when the request raised: a 404 (an alias, a private repo)
    # left the architecture "Unknown" for a Mixtral.
    out, _ = _inspect_main_model(monkeypatch, capsys, "org/Mixtral-8x7B-Instruct")
    assert "Yes (heuristic) (MoE)" in out


def test_dreamference_cli_controller_inspect_sample_payload_keeps_every_system_prompt():
    # A truthy "system" entry becomes the leading system message; "No Thinking" in the prompt
    # zeroes the temperature; the sample's own kwargs override the payload's defaults.
    payload = DreamferenceCLIController._inspect_sample_payload(
        {"prompt": "No Thinking", "system": "be brief", "kwargs": {"max_tokens": 5}},
        "org/m",
    )
    assert payload == {
        "model": "org/m",
        "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "No Thinking"},
        ],
        "max_tokens": 5,
        "temperature": 0,
        "stream": True,
        "stream_options": {"include_usage": True},
    }

    # Without a system prompt only the user message is sent, and the defaults stand.
    payload = DreamferenceCLIController._inspect_sample_payload({"prompt": "hello"}, "org/m")
    assert payload == {
        "model": "org/m",
        "messages": [{"role": "user", "content": "hello"}],
        "max_tokens": 8192,
        "temperature": 0.1,
        "stream": True,
        "stream_options": {"include_usage": True},
    }


def test_main_model_inspect_sends_nothing_when_the_server_is_down(monkeypatch, capsys):
    from unittest.mock import MagicMock

    import pytest
    import requests

    session = MagicMock()
    session.get.side_effect = requests.exceptions.ConnectionError("down")
    monkeypatch.setattr(requests, "Session", lambda: session)
    with pytest.raises(SystemExit) as ended:
        DreamferenceCLIController.run_cli(["main-model", "inspect"])
    assert ended.value.code == 1
    assert "does not answer" in " ".join(capsys.readouterr().out.split())
    session.get.assert_called_once()
    session.post.assert_not_called()


def test_dreamference_cli_controller_inspect_probe_roles_skips_a_role_whose_probe_raises():
    # A probe that raises (connection trouble) or is refused must leave that role out of
    # the list, not abort the remaining probes.
    from unittest.mock import MagicMock

    def post(url, json, headers, timeout):
        role = json["messages"][-1]["role"]
        if role == "tool":
            raise OSError("connection reset")
        resp = MagicMock()
        resp.status_code = 400 if json["messages"][0]["role"] == "system" else 200
        return resp

    session = MagicMock()
    session.post.side_effect = post
    roles = DreamferenceCLIController._inspect_probe_roles(session, "http://h/v1", "org/m", {})
    assert roles == "user, assistant"
    assert session.post.call_count == 4


def test_dreamference_cli_controller_inspect_print_capabilities_reports_a_streaming_model():
    # A model that streams prints its time to first token and, when measured, its decode speed.
    from unittest.mock import MagicMock

    capabilities = {
        "kv_cache": "fp8",
        "moe": "No",
        "roles": "user, assistant",
        "tags": "none",
        "reasoning": True,
        "tools": False,
        "json": True,
        "artifact": False,
        "chatml": True,
        "stream": {"supports": True, "ttft": 0.25, "decode_tps": 42.0},
    }
    out = MagicMock()
    DreamferenceCLIController._inspect_print_capabilities(out, capabilities)
    lines = [c.args[0] for c in out.print.call_args_list]
    assert any("TTFT: 0.250s, decode: 42.0 tok/s on code" in line for line in lines)

    capabilities["stream"] = {"supports": True, "ttft": 0.5, "decode_tps": 0}
    out = MagicMock()
    DreamferenceCLIController._inspect_print_capabilities(out, capabilities)
    lines = [c.args[0] for c in out.print.call_args_list]
    assert any("TTFT: 0.500s)" in line for line in lines)

    capabilities["stream"] = {"supports": False}
    out = MagicMock()
    DreamferenceCLIController._inspect_print_capabilities(out, capabilities)
    lines = [c.args[0] for c in out.print.call_args_list]
    assert any("Streaming:[/cyan]   No" in line for line in lines)


def _run_sample_prompts_with(status_code: int):
    """Runs `_inspect_run_sample_prompts` against a session whose every post answers `status_code`.

    Returns:
        The console mock, the session mock, the responses handed out and the row reader mock.
    """
    from unittest.mock import MagicMock

    from dreamference.cli.model_deep_inspector import ModelDeepInspector

    responses = []

    def post(url, json, headers, timeout, stream):
        resp = MagicMock()
        resp.status_code = status_code
        resp.text = "server\nfailure"
        responses.append(resp)
        return resp

    session = MagicMock()
    session.post.side_effect = post
    out = MagicMock()
    row = ("p", "[green]OK[/green]", "1.00", "10.0", "N/A", "snippet")
    with (
        patch.object(ModelDeepInspector, "_spec_counters", return_value=None),
        patch("dreamference.cli.dreamference_cli_controller.time.time", return_value=100.0),
        patch.object(
            DreamferenceCLIController, "_inspect_read_sample_row", return_value=row
        ) as read_row,
    ):
        DreamferenceCLIController._inspect_run_sample_prompts(out, session, "http://h", "org/m", {})
    return out, session, responses, read_row


def test_dreamference_cli_controller_inspect_run_sample_prompts_reads_a_200_and_closes_it():
    # A 200 is read into the table by the row reader, and every streamed response is
    # closed afterwards so its socket does not linger in CLOSE-WAIT.
    out, session, responses, read_row = _run_sample_prompts_with(200)
    assert session.post.call_count == 4
    assert read_row.call_count == 4
    assert all(resp.close.called for resp in responses)
    assert not any("Error" in str(c.args[0]) for c in out.print.call_args_list)


def test_dreamference_cli_controller_inspect_run_sample_prompts_reports_a_non_200_and_closes_it():
    # A non-200 skips the row reader, prints the status and still closes the response.
    out, _session, responses, read_row = _run_sample_prompts_with(500)
    read_row.assert_not_called()
    assert all(resp.close.called for resp in responses)
    printed = [str(c.args[0]) for c in out.print.call_args_list]
    assert printed.count("[red]Error 500[/red]\n") == 4


INIT_HOST = "http://192.0.2.10:8000"
SETTINGS = "# mine\nmarker_key = 7\n"


@pytest.fixture
def run_init(tmp_path, monkeypatch, capsys):
    """Runs `ragon-admin … init …` in `tmp_path`; only the processes it would start are recorded."""
    from dreamference.cli.first_run import FirstRun
    from dreamference.runner import CodexInstaller

    started = []

    def record(cls, log, command, env, timeout, shown):
        started.append((shown, env.get("DREAMFERENCE_VLLM_HOST")))
        if "-o" in command:
            answer = pathlib.Path(command[command.index("-o") + 1])
            answer.write_text("ready", encoding="utf-8")
        return 0

    class NoIndex:
        def index_workspace(self, force_reindex=False):
            return {"total_indexed_files": 0, "total_ast_symbols": 0}

    monkeypatch.delenv("DREAMFERENCE_VLLM_HOST", raising=False)
    monkeypatch.delenv("DREAMFERENCE_CONFIG_PATH", raising=False)
    monkeypatch.setattr("dreamference.cli.first_run.shutil.which", lambda name: f"/usr/bin/{name}")
    monkeypatch.setattr(
        CodexInstaller, "get_codex_executable", classmethod(lambda cls: "/opt/ragon/bin/ragon")
    )
    monkeypatch.setattr(FirstRun, "log_path", classmethod(lambda cls: tmp_path / "first-run.log"))
    monkeypatch.setattr(FirstRun, "logged", classmethod(record))
    monkeypatch.setattr("dreamference.context_engine.ContextEngine", NoIndex)
    monkeypatch.setattr(DreamferenceCLIController, "_ask_auth_role", classmethod(lambda cls: None))
    monkeypatch.setattr(
        "dreamference.config.config_path_resolver.GLOBAL_DREAMFERENCE_CONFIG_PATH",
        tmp_path / "home" / "config.toml",
    )
    monkeypatch.chdir(tmp_path)

    def run(*argv):
        DreamferenceCLIController.run_cli(list(argv))
        return capsys.readouterr().out, started

    return run


def test_init_keeps_an_existing_settings_file(run_init, tmp_path, monkeypatch):
    # Another machine's server, so the first run's steps connect to nothing.
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", INIT_HOST)
    config = tmp_path / "dreamference.toml"
    config.write_text(SETTINGS)
    config.chmod(0o600)
    before = config.stat()

    out, _ = run_init("init")

    assert config.read_text() == SETTINGS
    assert (config.stat().st_mode, config.stat().st_ino) == (before.st_mode, before.st_ino)
    assert "kept as it is" in out


def test_init_leaves_a_settings_file_it_cannot_read(run_init, tmp_path):
    config = tmp_path / "dreamference.toml"
    config.write_text("marker_key = = 7\n")

    with pytest.raises(SystemExit) as stopped:
        run_init("init")

    assert "could not be read, so it was not changed" in str(stopped.value.code)
    assert config.read_text() == "marker_key = = 7\n"


@pytest.fixture
def init_on_a_fresh_home(run_init, tmp_path):
    """Runs `ragon-admin init --vllm-host` where no settings file exists."""
    config = tmp_path / "dreamference.toml"
    out, started = run_init("--config", str(config), "init", "--vllm-host", INIT_HOST)
    return config, started, out


def test_init_with_vllm_host_runs_its_first_steps_against_that_server(init_on_a_fresh_home):
    _, started, out = init_on_a_fresh_home
    assert f"Target Host:     {INIT_HOST}" in out
    # Another machine's server: nothing is downloaded or started here.
    assert out.count(f"skipped: the model server is {INIT_HOST}, not this machine") == 2
    assert [shown.split('"')[0].strip() for shown, _ in started] == [
        "ragon-admin host check",
        "ragon exec",
    ]
    assert started[-1][1] == INIT_HOST


def test_init_with_vllm_host_writes_that_server_into_the_config(init_on_a_fresh_home):
    config, _, _ = init_on_a_fresh_home
    assert INIT_HOST in config.read_text(encoding="utf-8")
    assert DreamferenceConfig(config_file=str(config)).vllm_host == INIT_HOST


def test_init_keeps_every_option_it_was_given(run_init, tmp_path):
    config = tmp_path / "named.toml"

    run_init(
        *("--config", str(config), "--agent", "codex", "--hf-token", "hf_example", "init"),
        *(
            "--vllm-host",
            INIT_HOST,
            "--model",
            "qwen3.8-27b-nvfp4-dflash2",
            "--draft-model",
            "org/draft",
        ),
    )

    saved = ConfigFileStorageManager.parse_config_file(config)
    assert saved == {
        "agent_runner": "codex",
        "hf_token": "hf_example",
        "vllm_host": INIT_HOST,
        "model": "qwen3.8-27b-nvfp4-dflash2",
        "draft_model": "org/draft",
    }
    if os.name == "posix":
        # A file that holds a token is its owner's alone.
        assert config.stat().st_mode & 0o777 == 0o600


def test_init_copies_an_existing_file_before_it_changes_it(run_init, tmp_path):
    config = tmp_path / "named.toml"
    config.write_text(SETTINGS)
    config.chmod(0o600)
    first, second = tmp_path / "named.toml.bak", tmp_path / "named.toml.bak.1"
    argv = ("--config", str(config), "init", "--vllm-host")

    out, _ = run_init(*argv, INIT_HOST)

    assert ConfigFileStorageManager.parse_config_file(config) == {
        "marker_key": 7,
        "vllm_host": INIT_HOST,
    }
    assert first.read_text() == SETTINGS
    assert f"Changed vllm_host in {config}; the file as it was is in {first}" in out
    if os.name == "posix":
        assert {path.stat().st_mode & 0o777 for path in (config, first)} == {0o600}

    changed = config.read_text()
    out, _ = run_init(*argv, INIT_HOST)
    assert "kept as it is" in out and not second.exists()

    run_init(*argv, "http://192.0.2.11:8000")
    assert first.read_text() == SETTINGS
    assert second.read_text() == changed


def test_init_leaves_the_old_file_whole_when_the_write_breaks(run_init, tmp_path, monkeypatch):
    config = tmp_path / "named.toml"
    config.write_text(SETTINGS)

    def half(data, handle):
        handle.write("marker")
        raise OSError("disk full")

    monkeypatch.setattr("toml.dump", half)
    with pytest.raises(SystemExit) as stopped:
        run_init("--config", str(config), "init", "--model", "qwen3.8-27b-nvfp4-dflash2")

    assert "disk full" in str(stopped.value.code)
    assert config.read_text() == SETTINGS
    assert (tmp_path / "named.toml.bak").read_text() == SETTINGS
    assert not list(tmp_path.glob(".*.tmp"))


def test_init_writes_the_server_into_the_users_file_not_a_repositorys(run_init, tmp_path):
    repository = tmp_path / "dreamference.toml"
    repository.write_text(SETTINGS)

    run_init("init", "--vllm-host", INIT_HOST)

    assert repository.read_text() == SETTINGS
    saved = ConfigFileStorageManager.parse_config_file(tmp_path / "home" / "config.toml")
    assert saved["vllm_host"] == INIT_HOST
    assert DreamferenceConfig().vllm_host == INIT_HOST


@pytest.mark.parametrize("flag", ["--vllm-host", "--model", "--draft-model"])
def test_init_refuses_an_empty_option(run_init, tmp_path, flag):
    with pytest.raises(SystemExit) as stopped:
        run_init("init", flag, "")

    assert f"{flag} was given an empty value" in str(stopped.value.code)
    assert not (tmp_path / "dreamference.toml").exists()


@pytest.mark.parametrize("model", ["unknown-model", "example/unlisted-model"])
def test_init_refuses_an_unoffered_model_before_writing(run_init, tmp_path, monkeypatch, model):
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", INIT_HOST)
    path = tmp_path / "named.toml"
    path.write_text(SETTINGS, encoding="utf-8")
    try:
        with pytest.raises(SystemExit) as stopped:
            run_init("--config", str(path), "init", "--model", model)
    finally:
        assert path.read_text(encoding="utf-8") == SETTINGS
        assert not list(tmp_path.glob("named.toml.bak*"))
    assert "not a model Ragon offers" in str(stopped.value.code)
