"""A private repository can never leave the forge (specs/DREAMFERENCE_RAGON_FORGEJO.md §5.3, O6).

Two layers. The first runs in the suite with everything mocked: the GitHub mirror skips a private
or never-mirror repository by name and by visibility, and stops without sending anything when it
cannot read visibility. The second runs a throwaway Forgejo in Docker (marked `forge_container`,
run with RAGON_FORGE_CONTAINER_TESTS=1, never the node's own forge): the API refuses a push
mirror on a private repository, and the mirror job, pointed at a local bare stand-in for GitHub,
sends a shared repository's branches and never the private one's.
"""

import argparse
import os
import shlex
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest
from conftest import THROWAWAY_FORGE_ID

from dreamference.forge import (
    ForgeAccounts,
    ForgeAppIni,
    ForgeContainer,
    ForgeGithubMirror,
    ForgeRepositories,
    ForgeSettings,
    forge_github_mirror,
)
from dreamference.forge.forge_command import ForgeCommand
from dreamference.forge.forge_service import UNIT, ForgeService

PRIVATE = {
    "full_name": "dreamference/archive-pre-rewrite",
    "name": "archive-pre-rewrite",
    "private": True,
}
MEMOS = {"full_name": "dreamference/memos", "name": "memos", "private": False}
SHARED = {"full_name": "dreamference/ragon", "name": "ragon", "private": False}


def configure_mirror():
    ForgeSettings.update_state(role="record")
    ForgeGithubMirror.save_settings(True, "dgxcoder")
    for repo in (PRIVATE, MEMOS, SHARED):
        ForgeRepositories.set_settings(
            repo["full_name"], scope="full", github=f"https://github.com/{repo['full_name']}.git"
        )


def test_private_and_never_mirror_repositories_are_skipped(monkeypatch):
    configure_mirror()
    monkeypatch.setattr(
        ForgeRepositories, "all", classmethod(lambda cls, token=None: [PRIVATE, MEMOS, SHARED])
    )
    sent = []
    monkeypatch.setattr(
        ForgeGithubMirror,
        "mirror_one",
        classmethod(lambda cls, name, destination, token: sent.append(name) or {"ok": True}),
    )
    assert ForgeGithubMirror.run() == 0
    assert sent == ["dreamference/ragon"]
    repositories = ForgeGithubMirror.status()["repositories"]
    assert "skipped" in repositories["dreamference/archive-pre-rewrite"]["error"]
    assert "skipped" in repositories["dreamference/memos"]["error"]


def test_a_missing_visibility_counts_as_private():
    assert ForgeRepositories.never_mirrored({"name": "x"})
    assert ForgeRepositories.never_mirrored({"name": "x", "private": None})
    assert not ForgeRepositories.never_mirrored({"name": "x", "private": False})


def test_the_named_archives_are_never_mirrored_even_when_shared():
    for name in ("archive-pre-rewrite", "memos"):
        assert ForgeRepositories.never_mirrored({"name": name, "private": False}), name


def test_a_repository_starts_off_an_unknown_scope_reads_as_full_and_none_removes_a_setting():
    assert ForgeRepositories.settings("o/r") == {"scope": "off", "exempt": [], "github": None}
    ForgeRepositories.set_settings("o/r", scope="bogus", github="https://github.com/o/r")
    assert ForgeRepositories.settings("o/r")["scope"] == "full"
    ForgeRepositories.set_settings("o/r", github=None)
    assert ForgeRepositories.config()["repositories"]["o/r"] == {"scope": "bogus"}


def test_the_listing_reads_every_page_private_ones_included_and_fails_on_an_error(monkeypatch):
    paths = []

    def api(cls, method, path, token, body=None, timeout=30):
        paths.append(path)
        count = 50 if "&page=1&" in path else 3
        return 200, {"data": [{"full_name": f"o/{len(paths)}-{i}"} for i in range(count)]}

    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    assert len(ForgeRepositories.all("t")) == 53
    assert len(paths) == 2 and all("private=true" in path for path in paths)
    monkeypatch.setattr(
        ForgeContainer, "api", classmethod(lambda cls, *a, **k: (500, {"data": []}))
    )
    with pytest.raises(RuntimeError, match="HTTP 500"):
        ForgeRepositories.all("t")


def test_the_mirror_stops_when_it_cannot_read_visibility(monkeypatch):
    configure_mirror()

    def unreadable(cls, token=None):
        raise RuntimeError("HTTP 500")

    monkeypatch.setattr(ForgeRepositories, "all", classmethod(unreadable))
    monkeypatch.setattr(
        ForgeGithubMirror,
        "mirror_one",
        classmethod(lambda *a: pytest.fail("sent without visibility")),
    )
    assert ForgeGithubMirror.run() == 2
    assert "visibility" in ForgeGithubMirror.status()["stopped"]


def test_no_node_allows_forgejos_own_push_mirrors(tmp_path):
    for role in ("record", "mirror"):
        ForgeAppIni.write(tmp_path / role, "gx10-1a2b", role)
        assert "DISABLE_NEW_PUSH = true" in ForgeAppIni.path(tmp_path / role).read_text(
            encoding="utf-8"
        )
    assert "[mirror]\nENABLED = false" in ForgeAppIni.path(tmp_path / "record").read_text(
        encoding="utf-8"
    )


def test_the_tick_removes_any_push_mirror_and_names_a_private_one(monkeypatch):
    monkeypatch.setattr(
        ForgeRepositories, "all", classmethod(lambda cls, token=None: [PRIVATE, SHARED])
    )
    deleted = []

    def api(cls, method, path, token, body=None, timeout=30):
        if method == "DELETE":
            deleted.append(path)
            return 204, None
        return 200, [{"remote_name": "remote_mirror_x"}] if "archive" in path else []

    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    lines = ForgeRepositories.remove_push_mirrors()
    assert deleted == ["/repos/dreamference/archive-pre-rewrite/push_mirrors/remote_mirror_x"]
    assert "Removed" in lines[0] and "PRIVATE" in lines[0]


def test_a_push_mirror_list_the_forge_would_not_give_removes_nothing(monkeypatch):
    monkeypatch.setattr(ForgeRepositories, "all", classmethod(lambda cls, token=None: [SHARED]))

    def api(cls, method, path, token, body=None, timeout=30):
        assert method == "GET", path
        return 500, [{"remote_name": "remote_mirror_x"}]

    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    assert ForgeRepositories.remove_push_mirrors() == []


def test_a_push_mirror_forgejo_would_not_remove_is_not_reported_removed(monkeypatch):
    monkeypatch.setattr(ForgeRepositories, "all", classmethod(lambda cls, token=None: [PRIVATE]))

    def api(cls, method, path, token, body=None, timeout=30):
        return (500, None) if method == "DELETE" else (200, [{"remote_name": "remote_mirror_x"}])

    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    lines = ForgeRepositories.remove_push_mirrors()
    assert len(lines) == 1 and "Could not remove" in lines[0] and "PRIVATE" in lines[0]
    assert "(500)" in lines[0]


def test_an_archive_forgejo_would_not_make_private_is_not_reported_private(
    tmp_path, monkeypatch, capsys
):
    monkeypatch.setattr(ForgeRepositories, "create", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(ForgeAccounts, "admin_token", classmethod(lambda cls: "t"))
    monkeypatch.setattr(
        ForgeRepositories,
        "git",
        classmethod(lambda cls, *a, **k: subprocess.CompletedProcess(a, 0, "", "")),
    )
    monkeypatch.setattr(ForgeRepositories, "set_settings", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(
        ForgeContainer, "api", classmethod(lambda cls, method, *a, **k: (500, None))
    )
    bundle = tmp_path / "old.bundle"
    assert ForgeRepositories.import_bundles([bundle], "owner/archive-pre-rewrite") is False
    out = capsys.readouterr().out
    assert "private, archived" not in out and "(500)" in out


# -- a throwaway Forgejo -----------------------------------------------------------------------------


def free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@pytest.fixture
def throwaway_forge(monkeypatch, request):
    """A Forgejo of the pinned image on free loopback ports, removed afterwards."""
    if os.environ.get("RAGON_FORGE_CONTAINER_TESTS") != "1":
        # A release-gate run (RAGON_RELEASE_GATE=1, the forge-container workflow) must run the
        # container: a skip there would report green without a Forgejo ever starting.
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(
                "RAGON_RELEASE_GATE=1 but RAGON_FORGE_CONTAINER_TESTS is not 1: no Forgejo would run"
            )
        pytest.skip("set RAGON_FORGE_CONTAINER_TESTS=1 to run the throwaway Forgejo")
    name = f"ragon-forge-test-{os.getpid()}"
    monkeypatch.setattr(ForgeContainer, "name", name)
    monkeypatch.setattr(ForgeContainer, "network", name)
    monkeypatch.setattr(ForgeContainer, "http_port", free_port())
    monkeypatch.setattr(ForgeContainer, "ssh_port", free_port())
    data = ForgeSettings.make_private_dirs()
    ForgeAppIni.write(data, "forge-test", "record")
    assert ForgeContainer.ensure_image() and ForgeContainer.ensure_network()
    argv = ForgeContainer.run_arguments(data, [])
    argv.insert(2, "-d")
    try:
        started = subprocess.run(argv, capture_output=True, text=True, check=False)
        assert started.returncode == 0, started.stderr
        request.node.stash[THROWAWAY_FORGE_ID] = started.stdout.strip()
        assert ForgeContainer.wait_until_answering(120)
        ready, _ = ForgeAccounts.ensure()
        assert ready
        yield data
    finally:
        subprocess.run(["docker", "rm", "-f", name], capture_output=True, check=False)
        subprocess.run(["docker", "network", "rm", name], capture_output=True, check=False)
        # The container wrote as the image's user; clear what it left before pytest's cleanup.
        subprocess.run(["chmod", "-R", "u+rwX", str(data)], capture_output=True, check=False)


@pytest.mark.forge_container
def test_the_running_forge_survives_a_second_accounts_service(
    throwaway_forge, request, tmp_path, monkeypatch, capsys
):
    data = throwaway_forge
    first_id = request.node.stash[THROWAWAY_FORGE_ID]
    first_state = ForgeSettings.state()
    marker = ForgeSettings.share_dir() / "native-fixture-marker"
    marker.write_text("first account's state")
    assert ForgeContainer.running()

    second_home = tmp_path / "second account"
    second_home.mkdir()
    with monkeypatch.context() as second:
        second.setenv("HOME", str(second_home))
        unit = ForgeService.units()[UNIT]
        assert "ExecStartPre=" not in unit
        parser = argparse.ArgumentParser()
        ForgeCommand.add_parser(parser.add_subparsers())
        for directive, expected in (("ExecStart", 1), ("ExecStop", 0)):
            command = next(line for line in unit.splitlines() if line.startswith(directive + "="))
            args = parser.parse_args(shlex.split(command.split("=", 1)[1])[1:])
            assert ForgeCommand.dispatch(args) == expected
        assert ForgeContainer.name in capsys.readouterr().err
        assert not ForgeContainer.running()

    result = ForgeContainer.docker(
        ["inspect", "-f", "{{.Id}} {{.State.Running}}", ForgeContainer.name]
    )
    assert result.stdout.strip() == f"{first_id} true"
    assert ForgeSettings.data_dir() == data and ForgeSettings.state() == first_state
    assert marker.read_text() == "first account's state"
    assert ForgeContainer.api("GET", "/user", ForgeAccounts.admin_token())[0] == 200


@pytest.mark.forge_container
def test_a_private_repository_never_reaches_github(throwaway_forge, tmp_path, monkeypatch):
    token = ForgeAccounts.admin_token()
    assert ForgeRepositories.ensure_organisation("dreamference")
    assert ForgeRepositories.create("dreamference", "archive-pre-rewrite", private=True)
    assert ForgeRepositories.create("dreamference", "ragon", private=False)

    # The API refuses a push mirror on the private repository (on any, as configured).
    status, _ = ForgeContainer.api(
        "POST",
        "/repos/dreamference/archive-pre-rewrite/push_mirrors",
        token,
        {
            "remote_address": "https://github.com/example/leak.git",
            "interval": "8h",
            "sync_on_commit": True,
        },
    )
    assert status in (400, 403, 404, 422), status

    # Content in both, pushed as forge-admin.
    work = tmp_path / "w"
    subprocess.run(["git", "init", "-q", "-b", "main", str(work)], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            str(work),
            "-c",
            "user.name=d",
            "-c",
            "user.email=d@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "one",
        ],
        check=True,
    )
    environment = ForgeRepositories.git_environment(token)
    for repo in ("archive-pre-rewrite", "ragon"):
        pushed = subprocess.run(
            [
                "git",
                "-C",
                str(work),
                *ForgeRepositories.forge_credential_arguments(),
                "push",
                "-q",
                ForgeRepositories.forge_url(f"dreamference/{repo}"),
                "main",
            ],
            env=environment,
            capture_output=True,
            text=True,
        )
        assert pushed.returncode == 0, pushed.stderr

    # Local bare stand-ins for GitHub, configured as each repository's destination.
    stand_ins = {}
    for repo in ("archive-pre-rewrite", "ragon"):
        stand_ins[repo] = tmp_path / "github" / f"{repo}.git"
        subprocess.run(["git", "init", "-q", "--bare", str(stand_ins[repo])], check=True)
        ForgeRepositories.set_settings(
            f"dreamference/{repo}", scope="off", github=str(stand_ins[repo])
        )
    monkeypatch.setattr(forge_github_mirror, "GITHUB_PREFIX", str(tmp_path / "github"))
    ForgeSettings.update_state(role="record")
    ForgeGithubMirror.save_settings(True, "")
    ForgeGithubMirror.run()

    def heads(path: Path) -> str:
        return subprocess.run(
            ["git", "-C", str(path), "for-each-ref", "refs/heads"], capture_output=True, text=True
        ).stdout

    assert "refs/heads/main" in heads(stand_ins["ragon"]), ForgeGithubMirror.status()
    assert heads(stand_ins["archive-pre-rewrite"]) == "", "the private repository's refs arrived"

    # Visibility unreadable: the job stops instead of pushing anything.
    work_commit = subprocess.run(
        [
            "git",
            "-C",
            str(work),
            "-c",
            "user.name=d",
            "-c",
            "user.email=d@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "two",
        ],
        check=True,
    )
    assert work_commit.returncode == 0
    subprocess.run(
        [
            "git",
            "-C",
            str(work),
            *ForgeRepositories.forge_credential_arguments(),
            "push",
            "-q",
            ForgeRepositories.forge_url("dreamference/ragon"),
            "main",
        ],
        env=environment,
        check=True,
    )
    before = heads(stand_ins["ragon"])

    def unreadable(cls, token=None):
        raise RuntimeError("HTTP 500")

    monkeypatch.setattr(ForgeRepositories, "all", classmethod(unreadable))
    assert ForgeGithubMirror.run() == 2
    time.sleep(0.1)
    assert heads(stand_ins["ragon"]) == before


def test_an_archive_is_private_before_its_history_is_pushed(tmp_path, monkeypatch):
    # The repository may already exist and be public: the pre-rewrite history must not land there.
    calls = []
    monkeypatch.setattr(ForgeRepositories, "create", classmethod(lambda cls, *a, **k: True))
    monkeypatch.setattr(ForgeAccounts, "admin_token", classmethod(lambda cls: "t"))

    def git(cls, work, arguments, environment=None, timeout=0):
        calls.append("push" if "push" in arguments else "fetch")
        return subprocess.CompletedProcess(arguments, 0, "", "")

    def api(cls, method, path, token, body=None, timeout=30):
        calls.append(f"{method} {sorted(body or {})}")
        return 200, {}

    monkeypatch.setattr(ForgeRepositories, "git", classmethod(git))
    monkeypatch.setattr(ForgeRepositories, "set_settings", classmethod(lambda cls, *a, **k: None))
    monkeypatch.setattr(ForgeContainer, "api", classmethod(api))
    assert ForgeRepositories.import_bundles([tmp_path / "old.bundle"], "owner/archive-pre-rewrite")
    assert "PATCH ['private']" in calls[: calls.index("push")], calls


def test_forge_accounts_show_password_once_prints_on_a_terminal_and_elsewhere(monkeypatch, capsys):
    # The generated password is shown once on a terminal, or only named as kept, elsewhere.
    from pathlib import PurePosixPath

    monkeypatch.setattr(
        ForgeSettings, "secret_path", classmethod(lambda cls, name: PurePosixPath("/tmp") / name)
    )
    monkeypatch.setattr(sys.stdout, "isatty", lambda: True)
    ForgeAccounts.show_password_once("Abc123Abc123Abc123Abc123")
    out = capsys.readouterr().out
    assert "Abc123Abc123Abc123Abc123" in out and "/tmp/owner-password" in out
    monkeypatch.setattr(sys.stdout, "isatty", lambda: False)
    ForgeAccounts.show_password_once("Abc123Abc123Abc123Abc123")
    out = capsys.readouterr().out
    assert "Abc123Abc123Abc123Abc123" not in out and "/tmp/owner-password" in out
