"""Unit tests for scripts/turn_end_compaction_click_acceptance.py, the click task's hidden grader.

The grader is copied into a scratch clone of click 8.1.7 after a bench session and shells out to
the interpreter with `src/` on PYTHONPATH; here every probe runs against synthetic answers, with
no real click, subprocess, path or environment touched.
"""

from types import SimpleNamespace

import pytest

HERE = __file__
ACC = HERE[: HERE.index("/tests/")] + "/scripts/turn_end_compaction_click_acceptance.py"


def _acc_module():
    """Loads the grader once, from a resolved path, under an off-namespace name."""
    import importlib.util

    spec = importlib.util.spec_from_file_location("acc_under_test", ACC.replace("/../", "/"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


INVOCES = [
    SimpleNamespace(
        exit_code=0,
        stdout="old=x older=y\n",
        stderr="DeprecationWarning: 'old' is deprecated. Use --new.\n",
    ),
    SimpleNamespace(exit_code=0, stdout="", stderr=""),
    SimpleNamespace(output="--old  (DEPRECATED)\n"),
    SimpleNamespace(output="a" * 55 + "\n"),
    SimpleNamespace(output="a" * 80 + "\n"),
    SimpleNamespace(output="b" * 66 + "\n"),
]


class _CliRunner:
    """A click 8.1.7 runner: `mix_stderr` returns stdout and stderr separately."""

    def __init__(self, mix_stderr=True, **kw):
        pass

    def invoke(self, cli, args, **kw):
        return INVOCES.pop(0)


def _deco(*a, **kw):
    """`click.command`/`click.option` under the stub: no-op, pass-through."""
    return (lambda f: f) if not a or not callable(a[0]) else a[0]


ANSWERS = {"warn": (1, "", "DeprecationWarning: click.parser moved"), "clean": (0, "", "")}


@pytest.fixture
def acc(monkeypatch):
    """The grader module, with `subprocess.run`, `Path` and the env re-pointed at a scratch clone."""
    calls = []
    module = _acc_module()

    def run(cmd, **kw):
        calls.append((cmd, kw))
        argv = " ".join(cmd[2:])
        code = ANSWERS["warn" if "import click.parser" in argv else "clean"]
        return SimpleNamespace(returncode=code[0], stdout=code[1], stderr=code[2])

    module.click.testing.CliRunner = _CliRunner
    module.click.command = _deco
    module.click.option = _deco

    class P:
        def __init__(self, s):
            self.s = s

        def __fspath__(self):
            return self.s

        def __str__(self):
            return self.s

        def parents(self, n):
            return P("scratch")

        def __truediv__(self, other):
            return P(self.s.rstrip("/") + "/" + str(other))

        def resolve(self):
            return P(HERE)

        def is_file(self):
            return True

    monkeypatch.setattr(module, "Path", P)
    monkeypatch.setattr(module, "SRC", "scratch/src")
    monkeypatch.setattr(module.os, "environ", {"PYTHONPATH": "scratch/src"})
    monkeypatch.setattr(module.sys, "executable", "scratch/python3")
    monkeypatch.setattr(module.subprocess, "run", run)
    module._calls = calls
    yield module


def test_the_grader_shells_out_with_src_on_the_path(acc):
    """`_python` keeps the interpreter, the scratch `src` on PYTHONPATH and a 60 s budget."""
    assert acc._python("-c", "pass").returncode == 0
    cmd, kw = acc._calls[0]
    assert cmd[0] == "scratch/python3" and cmd[1:] == ["-c", "pass"]
    assert kw["env"]["PYTHONPATH"] == "scratch/src" and kw["timeout"] == 60


def test_a_clean_click_import_is_accepted(acc):
    """`import click` must stay silent under -W error::DeprecationWarning."""
    assert acc.test_hidden_import_click_does_not_warn() is None


def test_the_parser_move_is_accepted(acc):
    """click.parser must warn yet keep serving OptionParser and split_arg_string from _optparse."""
    assert acc.test_hidden_click_parser_warns_and_still_works() is None


def test_the_deprecated_option_is_accepted(acc):
    """deprecated=True or a string must warn, stay usable and flag the option's help line."""
    assert acc.test_hidden_deprecated_option_warns_and_marks_help() is None


def test_the_help_width_option_is_accepted(acc, monkeypatch):
    """CLICK_HELP_WIDTH must wrap at 60 and 120 and yield to an explicit terminal_width of 70."""
    assert acc.test_hidden_help_width_from_environment(monkeypatch) is None
