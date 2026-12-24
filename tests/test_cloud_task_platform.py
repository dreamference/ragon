"""Cloud tasks on macOS and Windows nodes (remote sessions RS9, RS-1, RS-7): sandboxes on stand-ins."""

import sys

import pytest

from dreamference.remote import cloud_task_platform as plat
from dreamference.remote.cloud_node_job import NodeJob
from dreamference.remote.cloud_task_isolation import Isolation
from dreamference.remote.cloud_task_result import Result
from dreamference.remote.cloud_task_sandbox import MODEL_ENDPOINT, Sandbox
from tests.test_cloud_node_jobs import DIFF, REPO, Runner

YES = lambda path: True  # noqa: E731
MODEL = {MODEL_ENDPOINT: "http://127.0.0.1:8000", "AWS_TOKEN": "x"}


@pytest.fixture(autouse=True)
def proven_windows(monkeypatch):
    """Stand-in for the recorded box proofs; without them macOS and Windows stay refused."""
    monkeypatch.setattr(plat, "WINDOWS_NETWORK_DENIAL_PROVEN", True)
    monkeypatch.setattr(plat, "MACOS_SANDBOX_PROVEN", True)


def job(task_id="task_a"):
    return {"task_id": task_id, "repo_url": REPO, "branch": "main", "prompt": "add y"}


def rig(tmp_path, platform, *, exists=lambda p: True, model=MODEL, ragon=None):
    runner = Runner()
    if ragon is None:
        ragon = "C:/tools/ragon.exe" if platform == "win32" else "ragon"
    sandbox = Sandbox(platform, model, ragon=ragon, exists=exists, windows_verified=True)
    jobs = NodeJob(
        Isolation(str(tmp_path / "jobs"), plat.own_sandbox_namespace, plat.keep_namespace),
        sandbox,
        runner,
    )
    return jobs, runner, sandbox


def space(tmp_path, tid="task_a"):
    return Isolation(str(tmp_path / "s"), plat.own_sandbox_namespace, plat.keep_namespace).create(
        tid
    )


# -- macOS: Seatbelt --------------------------------------------------------------------------


def test_mac_task_commands_run_under_a_seatbelt_profile(tmp_path):
    jobs, runner, _ = rig(tmp_path, "darwin")
    out = jobs.run(job(), lambda d: True)
    assert out.status == "completed" and out.diff == DIFF
    clone, *rest = runner.calls
    assert clone["argv"][0] == "git"  # the node-side clone, as on Linux
    assert rest and all(c["argv"][0] == plat.SANDBOX_EXEC for c in rest)
    assert all(c["argv"][-1] != "podman" for c in rest)


def test_seatbelt_denies_by_default_and_writes_only_the_tasks_folders(tmp_path):
    sp = space(tmp_path)
    argv = plat.seatbelt_argv(
        sp, ["ragon", "exec", "-"], port=8000, tools="/usr/local/bin", exists=YES
    )
    profile = argv[argv.index("-p") + 1]
    assert "(deny default)" in profile and "(deny network*)" in profile
    write = profile.split("(allow file-write*")[1].split('(literal "/dev/null")')[0]
    assert write.count("subpath") == 2 and 'param "WORK"' in write and 'param "HOME"' in write
    assert (
        '(deny file-write-unlink file-write-create (literal (param "WORK")) (literal (param "HOME")))'
        in profile
    )
    assert "/Users" not in profile and 'subpath "/"' not in profile
    assert argv[-3:] == ["ragon", "exec", "-"]


@pytest.mark.parametrize("directory", ["work", "home"])
def test_mac_step_refuses_a_replaced_task_directory(tmp_path, directory):
    jobs, runner, _ = rig(tmp_path, "darwin")
    sp = jobs.isolation.create("task_a")
    assert sp is not None
    path = sp.root / directory
    path.rename(sp.root / "original")
    path.mkdir()

    assert jobs.step(sp, ["git", "status"]).code != 0
    assert runner.calls == []


def test_mac_step_refuses_a_missing_task_directory(tmp_path):
    jobs, runner, _ = rig(tmp_path, "darwin")
    sp = jobs.isolation.create("task_a")
    assert sp is not None
    sp.home.rmdir()

    assert jobs.step(sp, ["git", "status"]).code != 0
    assert runner.calls == []


def test_seatbelt_network_is_the_model_port_or_nothing(tmp_path):
    sp = space(tmp_path)
    with_port = plat.seatbelt_argv(sp, ["x"], port=8000, tools="/usr", exists=YES)
    assert '(remote ip "localhost:8000")' in with_port[with_port.index("-p") + 1]
    none = plat.seatbelt_argv(sp, ["x"], port=None, tools="/usr", exists=YES)
    text = none[none.index("-p") + 1]
    assert "network-outbound" not in text and "(deny network*)" in text


@pytest.mark.parametrize("bad", ["8000; (allow default)", 0, 70000, -1, "8000"])
def test_seatbelt_refuses_a_port_that_is_not_a_port(tmp_path, bad):
    with pytest.raises(plat.SandboxUnavailableError):
        plat.seatbelt_argv(space(tmp_path), ["x"], port=bad, tools="/usr", exists=YES)


def test_seatbelt_paths_are_parameters_never_profile_text(tmp_path):
    sp = space(tmp_path)
    argv = plat.seatbelt_argv(
        sp, ["x"], port=None, tools="/opt/odd (allow default) dir", exists=YES
    )
    profile = argv[argv.index("-p") + 1]
    assert "odd" not in profile and "(allow default)" not in profile
    assert any(a.startswith("TOOLS=") and "odd (allow default) dir" in a for a in argv)
    assert any(a.startswith("WORK=") for a in argv) and any(a.startswith("HOME=") for a in argv)


def test_seatbelt_refuses_control_characters_in_a_path(tmp_path):
    with pytest.raises(plat.SandboxUnavailableError):
        plat.seatbelt_argv(
            space(tmp_path), ["x"], port=None, tools="/usr\n(allow default)", exists=YES
        )


def test_a_mac_without_sandbox_exec_fails_every_task_step_and_runs_nothing(tmp_path):
    jobs, runner, _ = rig(tmp_path, "darwin", exists=lambda p: False)
    out = jobs.run(job(), lambda d: True)
    assert out.status == "failed"
    assert runner.calls == []


def test_port_comes_from_the_model_endpoint_only():
    assert plat.model_port("http://127.0.0.1:8000") == 8000
    assert plat.model_port("http://localhost:9") == 9
    for url in (
        None, "", "https://primary:8000", "http://10.0.0.5:8000", "http://127.0.0.1",
        "http://127.0.0.1:99999", "http://127.0.0.1:x", "junk",
    ):  # fmt: skip
        assert plat.model_port(url) is None


def test_mac_without_a_model_port_gets_no_network(tmp_path):
    sandbox = Sandbox("darwin", {MODEL_ENDPOINT: "https://primary:8000"}, exists=lambda p: True)
    argv = sandbox.wrap(space(tmp_path), ["x"])
    assert "network-outbound" not in argv[argv.index("-p") + 1]


# -- Windows ----------------------------------------------------------------------------------


def test_windows_task_commands_run_under_the_unelevated_sandbox_in_the_work_folder(tmp_path):
    jobs, runner, _ = rig(tmp_path, "win32", ragon="C:/ragon/ragon.exe")
    out = jobs.run(job(), lambda d: True)
    assert out.status == "completed"
    clone, *rest = runner.calls
    assert clone["argv"][0] == "git"
    work = str(jobs.isolation.root / "task_a" / "work")
    for call in rest:
        argv = call["argv"]
        assert argv[:6] == [
            "C:/ragon/ragon.exe", "-c", 'windows.sandbox="unelevated"', "sandbox", "-P", ":workspace",
        ]  # fmt: skip
        assert argv[argv.index("-C") + 1] == work and "--" in argv


def test_windows_refuses_an_odd_profile_or_ragon_path(tmp_path):
    sp = space(tmp_path)
    for profile in (
        "",
        ":a b",
        "x; y",
        "../p",
        ":workspace\n",
        ":danger-full-access",
        ":read-only",
    ):
        with pytest.raises(plat.SandboxUnavailableError):
            Sandbox("win32", MODEL, profile=profile, windows_verified=True).wrap(sp, ["x"])
    with pytest.raises(plat.SandboxUnavailableError):
        Sandbox("win32", MODEL, ragon="r\nagon", windows_verified=True).wrap(sp, ["x"])


# -- every other platform fails closed --------------------------------------------------------


@pytest.mark.parametrize("platform", ["freebsd14", "cygwin", "", "aix"])
def test_a_platform_with_no_sandbox_never_runs_a_task_command(tmp_path, platform):
    jobs, runner, _ = rig(tmp_path, platform)
    out = jobs.run(job(), lambda d: True)
    assert out.status == "failed"
    assert runner.calls == []


def test_the_runner_never_sees_an_unwrapped_command_when_wrapping_raises(tmp_path):
    jobs, runner, _ = rig(tmp_path, "aix")
    sp = space(tmp_path)
    assert jobs.step(sp, ["ragon", "exec", "-"], "p") == Result(1, "", "SandboxUnavailableError")
    assert runner.calls == []


# -- the environment and the namespaces -------------------------------------------------------


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_environment_is_scrubbed_and_temp_is_the_tasks_own(tmp_path, platform, monkeypatch):
    monkeypatch.setenv("AWS_SECRET_ACCESS_KEY", "k")
    monkeypatch.setenv("GITHUB_TOKEN", "t")
    monkeypatch.setenv("SystemRoot", "C:/Windows")
    sp = space(tmp_path)
    env = Sandbox(platform, MODEL).environment(sp)
    assert {"AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "AWS_TOKEN"}.isdisjoint(env)
    assert env["HOME"] == env["USERPROFILE"] == str(sp.home)
    assert env["TMPDIR"] == env["TEMP"] == env["TMP"] == str(sp.home)
    assert env[MODEL_ENDPOINT] == MODEL[MODEL_ENDPOINT]
    assert ("SystemRoot" in env) == (platform == "win32")


def test_linux_environment_is_unchanged(tmp_path):
    env = Sandbox("linux", MODEL).environment(space(tmp_path))
    assert "TMPDIR" not in env and "TEMP" not in env and "SystemRoot" not in env


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_two_tasks_share_no_folder_or_sandbox_state(tmp_path, platform):
    jobs, _, sandbox = rig(tmp_path, platform)
    one, two = jobs.isolation.create("task_a"), jobs.isolation.create("task_b")
    assert one and two and one.root != two.root
    assert sandbox.environment(one)["TMPDIR"] != sandbox.environment(two)["TMPDIR"]
    if platform == "darwin":
        a, b = sandbox.wrap(one, ["x"]), sandbox.wrap(two, ["x"])
        assert [x for x in a if x.startswith(("WORK=", "HOME="))] != [
            x for x in b if x.startswith(("WORK=", "HOME="))
        ]
        assert not any(str(two.root) in x for x in a)


def test_own_sandbox_namespace_accepts_only_a_task_name():
    assert plat.own_sandbox_namespace("ragon-task-task_a")
    for name in (
        "",
        "task_a",
        "ragon-task-",
        "ragon-task-a b",
        "ragon-task-../x",
        "ragon-task-a\n",
    ):
        assert not plat.own_sandbox_namespace(name)
    assert plat.keep_namespace("ragon-task-a") is None


def test_seatbelt_network_names_loopback_only_never_every_host(tmp_path):
    argv = plat.seatbelt_argv(space(tmp_path), ["x"], port=8000, tools="/usr", exists=YES)
    profile = argv[argv.index("-p") + 1]
    assert '(remote ip "localhost:8000")' in profile
    assert "*:" not in profile and "mDNSResponder" not in profile  # no any-host, no DNS socket


def test_seatbelt_keeps_homebrew_data_and_the_keychain_out_of_reach(tmp_path):
    argv = plat.seatbelt_argv(space(tmp_path), ["x"], port=None, tools="/usr", exists=YES)
    profile = argv[argv.index("-p") + 1]
    assert "com.apple.SecurityServer" not in profile
    # `security` lists the user's keychains without that service (#1245).
    tool = profile.index('(deny process-exec (literal "/usr/bin/security"))')
    assert tool > profile.index("(allow process-exec")
    # Seatbelt takes the last rule that matches: the deny comes after the read allowance.
    deny = profile.index('(deny file-read* (subpath "/opt/homebrew/var"))')
    assert deny > profile.index("(allow file-read*\n") and '(subpath "/opt/homebrew")' in profile


def test_seatbelt_opens_the_root_folder_itself_and_nothing_below(tmp_path):
    argv = plat.seatbelt_argv(space(tmp_path), ["x"], port=None, tools="/usr", exists=YES)
    profile = argv[argv.index("-p") + 1]
    # From macOS 27 every program aborts at its start without this (#1245).
    assert '(allow file-read* (literal "/"))' in profile
    assert '(subpath "/")' not in profile and "(allow file-read*)" not in profile


def test_seatbelt_has_no_bare_mach_lookup_or_process_exec(tmp_path):
    argv = plat.seatbelt_argv(space(tmp_path), ["x"], port=None, tools="/usr", exists=YES)
    profile = argv[argv.index("-p") + 1]
    assert "(allow mach-lookup)" not in profile and "(allow process-exec)" not in profile
    assert profile.count("global-name") >= 1
    assert "(allow mach-lookup\n  (global-name" in profile
    assert '(subpath "/Library")' not in profile and '(subpath "/private/var/db")' not in profile
    exec_rule = profile.split("(allow process-exec")[1].split("(allow signal")[0]
    assert 'param "WORK"' in exec_rule and 'param "HOME"' not in exec_rule


def test_windows_is_refused_until_its_network_denial_is_proven(tmp_path):
    with pytest.raises(plat.SandboxUnavailableError):
        Sandbox("win32", MODEL).wrap(space(tmp_path), ["x"])
    jobs = NodeJob(
        Isolation(str(tmp_path / "j"), plat.own_sandbox_namespace, plat.keep_namespace),
        Sandbox("win32", MODEL),
        Runner(),
    )
    assert jobs.run(job(), lambda d: True).status == "failed"
    assert jobs.runner.calls == []


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_the_tasks_path_is_fixed_not_the_nodes(tmp_path, platform, monkeypatch):
    monkeypatch.setenv("PATH", "/home/user/bin:/evil")
    env = Sandbox(platform, MODEL).environment(space(tmp_path))
    assert "evil" not in env["PATH"] and "/home/user" not in env["PATH"]


@pytest.mark.skipif(sys.platform == "win32", reason="the Seatbelt tools root is a POSIX path")
def test_tools_root_is_the_binary_never_its_folder_or_the_disk():
    assert plat.tools_root("ragon") == "/usr"
    assert plat.tools_root("/opt/ragon/bin/ragon") == "/opt/ragon/bin/ragon"
    assert plat.tools_root("/ragon") == "/ragon"  # a file, not the root folder
    with pytest.raises(plat.SandboxUnavailableError):
        plat.tools_root("/")


def test_seatbelt_tool_rule_covers_only_the_executable():
    assert '(subpath (param "TOOLS"))' not in plat.SEATBELT
    assert '(literal (param "TOOLS"))' in plat.SEATBELT


def test_mac_inner_command_uses_the_configured_absolute_ragon_not_the_path(tmp_path):
    jobs, runner, _ = rig(tmp_path, "darwin", ragon="/opt/ragon/bin/ragon")
    assert jobs.run(job(), lambda d: True).status == "completed"
    inner = [c["argv"] for c in runner.calls if "exec" in c["argv"] and "-" in c["argv"]]
    assert inner and inner[0][-3:] == ["/opt/ragon/bin/ragon", "exec", "-"]
    assert all(a[-3:] != ["ragon", "exec", "-"] for a in inner)


def test_windows_inner_command_uses_the_configured_absolute_ragon(tmp_path):
    jobs, runner, _ = rig(tmp_path, "win32", ragon="C:/ragon/ragon.exe")
    jobs.run(job(), lambda d: True)
    inner = [c["argv"] for c in runner.calls if c["argv"][-2:] == ["exec", "-"]]
    assert inner and inner[0][-3:] == ["C:/ragon/ragon.exe", "exec", "-"]


def test_a_bare_configured_ragon_and_other_commands_stay_as_they_are():
    assert plat.task_tool("darwin", ["ragon", "exec", "-"], "ragon") == ["ragon", "exec", "-"]
    assert plat.task_tool("darwin", ["sh", "-s"], "/opt/ragon") == ["sh", "-s"]
    assert plat.task_tool("linux", ["ragon", "x"], "/opt/ragon") == ["ragon", "x"]
    with pytest.raises(plat.SandboxUnavailableError):
        plat.task_tool("darwin", ["ragon"], "/opt/r\nagon")


def test_windows_stays_refused_without_the_recorded_proof_even_when_verified(tmp_path, monkeypatch):
    monkeypatch.setattr(plat, "WINDOWS_NETWORK_DENIAL_PROVEN", False)
    jobs, runner, sandbox = rig(tmp_path, "win32", ragon="C:/ragon/ragon.exe")
    assert not sandbox.ready()
    out = jobs.run(job(), lambda d: True)
    assert out.status == "failed" and runner.calls == []
    with pytest.raises(plat.SandboxUnavailableError):
        sandbox.wrap(space(tmp_path), ["x"])
    assert not Sandbox("win32", MODEL).ready()


def test_unapproved_windows_profile_creates_no_space_and_runs_no_clone(tmp_path):
    jobs, runner, sandbox = rig(tmp_path, "win32", ragon="C:/tools/ragon.exe")
    sandbox.profile = ":read-only"
    assert jobs.run(job(), lambda _: True).status == "failed"
    assert runner.calls == []
    assert not jobs.isolation.root.exists()


@pytest.mark.parametrize(
    ("platform", "tool"),
    [
        ("win32", "ragon"),
        ("win32", "relative/ragon.exe"),
        ("win32", "/tools/ragon"),
        ("darwin", "relative/ragon"),
        ("darwin", "/"),
    ],
)
def test_unusable_host_tool_refuses_the_job_before_any_write(tmp_path, platform, tool):
    jobs, runner, _ = rig(tmp_path, platform, ragon=tool)
    assert jobs.run(job(), lambda _: True).status == "failed"
    assert not runner.calls
    assert not jobs.isolation.root.exists()


@pytest.mark.parametrize("platform", ["darwin", "win32"])
def test_endpoint_settings_do_not_forward_other_node_settings(tmp_path, platform):
    model = {**MODEL, "RAGON_NODE_TOKEN": "fixture", "RAGON_OTHER": "private"}
    jobs, runner, _ = rig(tmp_path, platform, model=model)
    assert jobs.run(job(), lambda _: True).status == "completed"
    for call in runner.calls:
        assert {"RAGON_NODE_TOKEN", "RAGON_OTHER"}.isdisjoint(call["env"])
        assert call["env"][MODEL_ENDPOINT] == MODEL[MODEL_ENDPOINT]


def test_a_mac_task_is_refused_until_its_sandbox_is_proven(tmp_path, monkeypatch):
    monkeypatch.setattr(plat, "MACOS_SANDBOX_PROVEN", False)
    jobs, runner, sandbox = rig(tmp_path, "darwin", ragon="/opt/ragon/bin/ragon")
    assert not sandbox.ready()
    with pytest.raises(plat.SandboxUnavailableError):
        sandbox.wrap(space(tmp_path), ["sh", "-s"])
    sent = []
    outcome = jobs.run(job(), lambda doc: sent.append(doc) or True)
    assert outcome.status == "failed" and runner.calls == []
    assert sent[0]["error"].startswith("This node cannot isolate a task yet. ")
