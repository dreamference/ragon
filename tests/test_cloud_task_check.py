"""What `ragon-admin cloud on` and `cloud status` find missing for cloud tasks (tracker #1337)."""

import sys

import pytest
from test_cloud_task_worker import program, tools

from dreamference.remote import cloud_task_check as check
from dreamference.remote import cloud_task_worker as worker

__all__ = ["tools"]  # the fixture
pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="the worker runs on Linux"
)
SETTING = "apparmor_restrict_unprivileged_userns"


@pytest.fixture
def rule(tmp_path, monkeypatch):
    """The machine's setting against user namespaces, on."""
    path = tmp_path / "rule"
    path.write_text("1\n")
    monkeypatch.setattr(check, "USERNS_RULE", path)
    return path


def test_a_machine_without_a_runtime_is_told_the_one_step(tools, monkeypatch, rule):
    monkeypatch.setenv("PATH", str(tools))
    (said,) = check.problems()
    assert "neither podman nor docker is here" in said and said.endswith(check.INSTALL_PODMAN)


def test_a_docker_this_user_may_not_use_leads_to_podman_not_to_more_rights(
    tools, monkeypatch, rule
):
    monkeypatch.setenv("PATH", str(tools))
    program(tools, "docker", "echo 'permission denied' >&2; exit 1")
    (said,) = check.problems()
    assert "docker: permission denied." in said and said.endswith(check.INSTALL_PODMAN)


@pytest.mark.parametrize(("value", "named"), [("1\n", True), ("0\n", False), (None, False)])
def test_a_refused_podman_is_put_down_to_the_setting_only_when_it_is_on(
    tools, monkeypatch, rule, value, named
):
    monkeypatch.setenv("PATH", str(tools))
    program(tools, "podman", "echo 'cannot clone: Operation not permitted' >&2; exit 125")
    rule.unlink() if value is None else rule.write_text(value)
    (said,) = check.problems()
    assert "podman: cannot clone" in said
    assert (check.LOAD_PROFILE in said) is named and (SETTING in said) is named


def test_no_answer_tells_anyone_to_switch_the_setting_off():
    for text in (check.LOAD_PROFILE, check.INSTALL_PODMAN):
        assert "sysctl" not in text and "=0" not in text


def test_root_is_sent_to_the_account_ragon_runs_under(tools, monkeypatch):
    monkeypatch.setattr("os.getuid", lambda: 0)
    (said,) = check.problems()
    assert said.startswith("Cloud tasks do not run as root.")


@pytest.mark.parametrize("runtime", ["podman", "other"])  # the suite lets no test start docker
def test_the_check_goes_on_to_the_image_and_a_trial(tools, monkeypatch, rule, tmp_path, runtime):
    monkeypatch.setenv("PATH", f"{tools}:/usr/bin:/bin")
    monkeypatch.setattr(worker, "RUNTIMES", ("podman", "other"))
    if runtime == "other":
        program(tools, "podman", "exit 125")
    log = tmp_path / "log"

    def answers(run, inspect=0):
        script = f"""echo "$@" >> {log}
case $1 in image) exit {inspect};; run) {run};; esac"""
        program(tools, runtime, script)

    answers("exit 0", inspect=1)
    assert check.problems() == ["The task image is not built. " + check.BUILD_HINT]
    answers("exit 0")
    assert check.problems() == []
    *_, removed, asked = log.read_text().splitlines()
    assert "rm --force --volumes " + check.CHECK_NAME in removed
    assert asked.startswith("ps ") and check.CHECK_NAME in asked  # that it is gone
    answers('echo "GLIBC_2.39 not found" >&2; exit 41')
    (said,) = check.problems()
    assert "GLIBC_2.39 not found" in said and check.BUILD_HINT in said
    answers('echo "Permission denied" >&2; exit 42')
    (said,) = check.problems()
    assert "cannot write" in said and check.BUILD_HINT not in said
    answers("exit 43")
    assert check.problems() == ["A task's container does not reach the model relay."]
    answers('echo "setting up uid map" >&2; exit 126')
    (said,) = check.problems()
    assert "setting up uid map" in said and check.BUILD_HINT not in said
    assert (SETTING in said) is (runtime == "podman")  # docker does not need what it forbids
