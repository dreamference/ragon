"""Unit tests for `scripts/turn_end_compaction_click_acceptance.py`."""

import importlib.util
import os
import sys
import textwrap
from collections.abc import Callable
from dataclasses import dataclass, field
from pathlib import Path
from types import ModuleType, SimpleNamespace

import click
import pytest
from click.testing import CliRunner as RealCliRunner

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "turn_end_compaction_click_acceptance.py"


def load_acceptance_module() -> ModuleType:
    spec = importlib.util.spec_from_file_location("turn_end_compaction_click_acceptance", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _default_width_resolver(env_width: str | None, terminal_width: int | None) -> int:
    if terminal_width is not None:
        return terminal_width
    if env_width is not None:
        return int(env_width)
    return 80


@dataclass(frozen=True)
class _OptionSpec:
    flag: str
    name: str
    deprecated: bool | str
    help_text: str


@dataclass
class _CommandSpec:
    callback: Callable[..., None]
    help_text: str
    options: list[_OptionSpec] = field(default_factory=list)


@dataclass(frozen=True)
class _RunnerBehavior:
    exit_code: int = 0
    run_callback: bool = True
    warn_on_deprecated: bool = True
    include_custom_reason: bool = True
    warn_when_unused: bool = False
    mark_help_deprecated: bool = True
    width_resolver: Callable[[str | None, int | None], int] = _default_width_resolver


class _FakeClick:
    def __init__(self) -> None:
        self._stdout_chunks: list[str] = []

    def echo(self, message: str) -> None:
        self._stdout_chunks.append(f"{message}\n")

    def drain_stdout(self) -> str:
        out = "".join(self._stdout_chunks)
        self._stdout_chunks.clear()
        return out

    def option(self, flag: str, **kwargs: object) -> Callable[[object], _CommandSpec]:
        deprecated_raw = kwargs.get("deprecated", False)
        deprecated = (
            deprecated_raw if isinstance(deprecated_raw, (bool, str)) else bool(deprecated_raw)
        )
        spec = _OptionSpec(
            flag=flag,
            name=flag.lstrip("-").replace("-", "_"),
            deprecated=deprecated,
            help_text=str(kwargs.get("help", "")),
        )

        def attach(target: object) -> _CommandSpec:
            if isinstance(target, _CommandSpec):
                target.options.insert(0, spec)
                return target
            assert callable(target)
            return _CommandSpec(callback=target, help_text="", options=[spec])

        return attach

    def command(self, **kwargs: object) -> Callable[[object], _CommandSpec]:
        help_text = str(kwargs.get("help", ""))

        def wrap(target: object) -> _CommandSpec:
            if isinstance(target, _CommandSpec):
                target.help_text = help_text
                return target
            assert callable(target)
            return _CommandSpec(callback=target, help_text=help_text)

        return wrap


class _FakeCliRunner:
    def __init__(
        self,
        fake_click: _FakeClick,
        behavior: _RunnerBehavior,
        *,
        mix_stderr: bool = True,
    ) -> None:
        self._fake_click = fake_click
        self._behavior = behavior
        self._mix_stderr = mix_stderr

    def invoke(
        self,
        cli: _CommandSpec,
        args: list[str],
        *,
        terminal_width: int | None = None,
    ) -> SimpleNamespace:
        if "--help" in args:
            text = self._render_help(cli, terminal_width)
            return SimpleNamespace(exit_code=0, stdout=text, stderr="", output=text)
        return self._run_command(cli, args)

    def _render_help(self, cli: _CommandSpec, terminal_width: int | None) -> str:
        width = self._behavior.width_resolver(os.environ.get("CLICK_HELP_WIDTH"), terminal_width)
        sections: list[str] = []
        if cli.help_text.strip():
            sections.append(textwrap.fill(cli.help_text.strip(), width=width))
        for opt in cli.options:
            tag = "  (DEPRECATED)" if opt.deprecated and self._behavior.mark_help_deprecated else ""
            sections.append(f"  {opt.flag} TEXT  {opt.help_text}{tag}")
        return "\n".join(sections) + "\n"

    def _run_command(self, cli: _CommandSpec, args: list[str]) -> SimpleNamespace:
        provided = {args[idx]: args[idx + 1] for idx in range(0, len(args) - 1, 2)}
        kwargs: dict[str, str | None] = {}
        stderr_lines: list[str] = []
        for opt in cli.options:
            kwargs[opt.name] = provided.get(opt.flag)
            if self._should_warn(opt, opt.flag in provided):
                stderr_lines.append(self._format_warning(opt))
        self._fake_click.drain_stdout()
        if self._behavior.run_callback:
            cli.callback(**kwargs)
        stdout = self._fake_click.drain_stdout()
        stderr = "".join(stderr_lines)
        output = stdout + stderr if self._mix_stderr else stdout
        return SimpleNamespace(
            exit_code=self._behavior.exit_code,
            stdout=stdout,
            stderr=stderr,
            output=output,
        )

    def _should_warn(self, opt: _OptionSpec, was_used: bool) -> bool:
        if not opt.deprecated or not self._behavior.warn_on_deprecated:
            return False
        return was_used or self._behavior.warn_when_unused

    def _format_warning(self, opt: _OptionSpec) -> str:
        custom = (
            f" {opt.deprecated}"
            if isinstance(opt.deprecated, str) and self._behavior.include_custom_reason
            else ""
        )
        return f"DeprecationWarning: Option '{opt.flag}' is deprecated.{custom}\n"


def _install_fake_click(
    monkeypatch: pytest.MonkeyPatch,
    module: ModuleType,
    behavior: _RunnerBehavior | None = None,
) -> None:
    active_behavior = behavior or _RunnerBehavior()
    fake_click = _FakeClick()

    def make_runner(*, mix_stderr: bool = True) -> _FakeCliRunner:
        return _FakeCliRunner(fake_click, active_behavior, mix_stderr=mix_stderr)

    monkeypatch.setattr(module, "click", fake_click)
    monkeypatch.setattr(module, "CliRunner", make_runner)


def _install_subprocess_stub(
    monkeypatch: pytest.MonkeyPatch,
    module: ModuleType,
    responder: Callable[[list[str]], tuple[int, str, str]],
) -> list[tuple[list[str], dict[str, object]]]:
    recorded: list[tuple[list[str], dict[str, object]]] = []

    def fake_run(cmd: list[str], **kwargs: object) -> SimpleNamespace:
        recorded.append((cmd, kwargs))
        returncode, stdout, stderr = responder(cmd)
        return SimpleNamespace(returncode=returncode, stdout=stdout, stderr=stderr)

    monkeypatch.setattr(module, "subprocess", SimpleNamespace(run=fake_run))
    return recorded


def test_default_src_points_to_parent_src_directory() -> None:
    module = load_acceptance_module()
    actual_src = module.SRC
    assert actual_src == str(SCRIPT.resolve().parents[1] / "src")


def test_python_helper_injects_src_pythonpath_and_timeout(monkeypatch: pytest.MonkeyPatch) -> None:
    module = load_acceptance_module()
    monkeypatch.setattr(module, "SRC", "/workspace/click-clone/src")
    monkeypatch.setattr(module, "sys", SimpleNamespace(executable="/opt/py/bin/python3"))
    monkeypatch.setattr(
        module,
        "os",
        SimpleNamespace(environ={"PATH": "/usr/bin", "PYTHONPATH": "/stale/path"}),
    )
    calls = _install_subprocess_stub(monkeypatch, module, lambda _cmd: (0, "ok\n", ""))

    done = module._python("-W", "error::DeprecationWarning", "-c", "import click")

    assert done.returncode == 0
    assert done.stdout == "ok\n"
    assert len(calls) == 1
    cmd, kwargs = calls[0]
    assert cmd == ["/opt/py/bin/python3", "-W", "error::DeprecationWarning", "-c", "import click"]
    assert kwargs["capture_output"] is True
    assert kwargs["text"] is True
    assert kwargs["timeout"] == 60
    assert kwargs["env"] == {"PATH": "/usr/bin", "PYTHONPATH": "/workspace/click-clone/src"}


def test_import_click_check_passes_when_import_emits_no_warning(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = load_acceptance_module()
    calls = _install_subprocess_stub(monkeypatch, module, lambda _cmd: (0, "", ""))

    module.test_hidden_import_click_does_not_warn()

    assert len(calls) == 1
    assert calls[0][0][1:] == ["-W", "error::DeprecationWarning", "-c", "import click"]


def test_import_click_check_rejects_deprecation_warning_on_import(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = load_acceptance_module()
    _install_subprocess_stub(
        monkeypatch,
        module,
        lambda _cmd: (1, "", "DeprecationWarning: click.parser imported at top level"),
    )

    with pytest.raises(AssertionError, match="DeprecationWarning"):
        module.test_hidden_import_click_does_not_warn()


def test_click_parser_check_passes_when_deprecated_reexports_and_optparse_exist(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    module = load_acceptance_module()
    src_dir = tmp_path / "src"
    optparse_file = src_dir / "click" / "_optparse.py"
    optparse_file.parent.mkdir(parents=True)
    optparse_file.write_text("# moved parser implementation\n", encoding="utf-8")
    monkeypatch.setattr(module, "SRC", str(src_dir))

    def responder(cmd: list[str]) -> tuple[int, str, str]:
        if "import click.parser" in cmd:
            return (1, "", "DeprecationWarning: 'click.parser' is deprecated.")
        return (0, "", "")

    calls = _install_subprocess_stub(monkeypatch, module, responder)

    module.test_hidden_click_parser_warns_and_still_works()

    assert [cmd[1:] for cmd, _ in calls] == [
        ["-W", "error::DeprecationWarning", "-c", "import click.parser"],
        ["-W", "ignore", "-c", "from click.parser import OptionParser, split_arg_string"],
    ]


@pytest.mark.parametrize(
    ("parser_probe", "reexport_probe", "create_optparse"),
    [
        ((0, "", ""), (0, "", ""), True),
        ((1, "", "ModuleNotFoundError: No module named 'click.parser'"), (0, "", ""), True),
        ((1, "", "DeprecationWarning: deprecated"), (1, "", "ImportError: missing symbol"), True),
        ((1, "", "DeprecationWarning: deprecated"), (0, "", ""), False),
    ],
)
def test_click_parser_check_rejects_missing_warning_reexport_or_optparse_file(
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
    parser_probe: tuple[int, str, str],
    reexport_probe: tuple[int, str, str],
    create_optparse: bool,
) -> None:
    module = load_acceptance_module()
    src_dir = tmp_path / "src"
    if create_optparse:
        optparse_file = src_dir / "click" / "_optparse.py"
        optparse_file.parent.mkdir(parents=True)
        optparse_file.write_text("# moved\n", encoding="utf-8")
    monkeypatch.setattr(module, "SRC", str(src_dir))
    _install_subprocess_stub(
        monkeypatch,
        module,
        lambda cmd: parser_probe if "import click.parser" in cmd else reexport_probe,
    )

    with pytest.raises(AssertionError):
        module.test_hidden_click_parser_warns_and_still_works()


def test_deprecated_option_check_passes_with_warnings_quiet_default_and_help_tag(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = load_acceptance_module()
    _install_fake_click(monkeypatch, module)

    module.test_hidden_deprecated_option_warns_and_marks_help()


@pytest.mark.parametrize(
    "behavior",
    [
        _RunnerBehavior(exit_code=2),
        _RunnerBehavior(run_callback=False),
        _RunnerBehavior(warn_on_deprecated=False),
        _RunnerBehavior(include_custom_reason=False),
        _RunnerBehavior(warn_when_unused=True),
        _RunnerBehavior(mark_help_deprecated=False),
    ],
)
def test_deprecated_option_check_rejects_incomplete_implementations(
    monkeypatch: pytest.MonkeyPatch,
    behavior: _RunnerBehavior,
) -> None:
    module = load_acceptance_module()
    _install_fake_click(monkeypatch, module, behavior)

    with pytest.raises(AssertionError):
        module.test_hidden_deprecated_option_warns_and_marks_help()


def test_help_width_check_passes_when_env_wraps_and_terminal_width_wins(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    module = load_acceptance_module()
    _install_fake_click(monkeypatch, module)

    module.test_hidden_help_width_from_environment(monkeypatch)


@pytest.mark.parametrize(
    "width_resolver",
    [
        lambda _env, _tw: 100,
        lambda _env, _tw: 60,
        lambda env, _tw: int(env) if env is not None else 80,
    ],
)
def test_help_width_check_rejects_ignored_env_stuck_width_or_ignored_override(
    monkeypatch: pytest.MonkeyPatch,
    width_resolver: Callable[[str | None, int | None], int],
) -> None:
    module = load_acceptance_module()
    _install_fake_click(monkeypatch, module, _RunnerBehavior(width_resolver=width_resolver))

    with pytest.raises(AssertionError):
        module.test_hidden_help_width_from_environment(monkeypatch)


def test_fake_click_isolation_does_not_mutate_global_click_module(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    original_command = click.command
    original_option = click.option
    original_runner = click.testing.CliRunner
    module = load_acceptance_module()
    _install_fake_click(monkeypatch, module)

    module.test_hidden_deprecated_option_warns_and_marks_help()
    module.test_hidden_help_width_from_environment(monkeypatch)

    assert sys.modules["click"] is click
    assert click.command is original_command
    assert click.option is original_option
    assert click.testing.CliRunner is original_runner
    assert click.testing.CliRunner is RealCliRunner
