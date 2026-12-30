"""The Windows sandbox crate's run: its helpers, and what each kind of session leaves out."""

import pytest

from dreamference.runner.codex_windows_sandbox_tests import (
    ABILITIES,
    CodexWindowsSandboxTests,
)

CAPTURE = "test(=unified_exec::tests::legacy_capture_emits_output_and_preserves_descendant_after_normal_exit)"
TTY_LIFECYCLE = "test(=unified_exec::tests::legacy_tty_job_terminates_and_preserves_descendants)"
RESTORED = (
    "legacy_capture_cancellation_terminates_descendants_without_timeout",
    "legacy_non_tty_powershell_interrupt_terminates_process",
    "legacy_tty_powershell_emits_output_and_accepts_input",
    "legacy_workspace_write_delete_is_limited_to_writable_roots",
)
ELEVATED = "elevated_non_tty_cmd_forwards_env_output_and_exit"
LUA = "helper_source_lookup_resolves_bin_junctions"
LOOPBACK = "elevated_loopback_is_closed_without_network"


def commands(have):
    return CodexWindowsSandboxTests.commands(
        CodexWindowsSandboxTests.load_filters(), set(have), "ci-test"
    )


def test_a_disposable_administrator_at_a_desktop_leaves_out_only_the_unsorted():
    build, tests, ignored = commands(ABILITIES)
    assert build[-3:] == ["-p", "codex-windows-sandbox", "--bins"]
    filterset = tests[tests.index("-E") + 1]
    assert CAPTURE in filterset
    assert TTY_LIFECYCLE in filterset
    assert not any(name in filterset for name in (ELEVATED, LUA, *RESTORED))
    assert ignored[ignored.index("--run-ignored") + 1] == "only"
    assert LOOPBACK in ignored[-1]


@pytest.mark.parametrize(
    ("have", "out", "kept"),
    [
        (("desktop",), (CAPTURE, TTY_LIFECYCLE, ELEVATED, LUA), ()),
        (("administrator",), (CAPTURE, TTY_LIFECYCLE, ELEVATED), (LUA,)),
        (("administrator", "desktop"), (CAPTURE, TTY_LIFECYCLE, ELEVATED), (LUA,)),
    ],
)
def test_a_session_leaves_out_only_what_it_cannot_do(have, out, kept):
    run = commands(have)
    assert len(run) == 2
    filterset = run[1][run[1].index("-E") + 1]
    assert all(name in filterset for name in out)
    assert not any(name in filterset for name in kept)


def test_an_ssh_login_has_no_desktop():
    assert "desktop" not in CodexWindowsSandboxTests.abilities({"SSH_CONNECTION": "a b c d"})
    assert "desktop" in CodexWindowsSandboxTests.abilities({})


def test_an_entry_without_a_reason_is_refused(tmp_path):
    path = tmp_path / "f.toml"
    path.write_text('[[test]]\nneeds = "desktop"\nfilter = "test(=a)"\n')
    with pytest.raises(ValueError, match="lacks"):
        CodexWindowsSandboxTests.load_filters(str(path))


def test_the_helpers_are_put_beside_the_test_programs(tmp_path, monkeypatch):
    target = tmp_path / "target"
    ran = []

    def call(command, **_):
        ran.append(command[1])
        if command[1] == "build":
            (target / "ci-test").mkdir(parents=True)
            for name in ("codex-windows-sandbox-setup.exe", "codex-command-runner.exe"):
                (target / "ci-test" / name).write_text(name)
            return 0
        assert (target / "ci-test" / "deps" / "codex-command-runner.exe").is_file()
        return 100

    monkeypatch.setattr("subprocess.call", call)
    status = CodexWindowsSandboxTests.run(str(tmp_path), str(target), str(tmp_path), "ci-test")
    assert status == 100
    assert ran[:2] == ["build", "nextest"]
