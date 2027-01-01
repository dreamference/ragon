"""scripts/as_team.py: the team bots' manifests, code owners, message guard, commits and reviews.

specs/DREAMFERENCE_ORGANISATION.md §5. GitHub is never reached: every request goes to a fake
session that answers from a table and records what was sent. Git runs for real in a temporary
repository, and the JSON web token is signed and verified with a throwaway key by `openssl`.
"""

import base64
import importlib.util
import json
import os
import re
import shutil
import subprocess
from datetime import UTC, datetime
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "as_team.py"
APPS = ROOT / ".github" / "apps"
API = "https://api.github.com"
REPO = "dreamference/ragon"
# A made-up name: the real denylist lives outside the repository, which never names what it forbids.
FORBIDDEN = "Zorblax"
PERSONAL = "Quillmere"
BASE_PERMISSIONS = {
    "contents": "write",
    "issues": "write",
    "metadata": "read",
    "pull_requests": "write",
}


def load_script() -> ModuleType:
    spec = importlib.util.spec_from_file_location("as_team", SCRIPT)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


as_team = load_script()


class FakeResponse:
    def __init__(self, status: int, payload: Any) -> None:
        self.status_code = status
        self.payload = payload
        self.content = b"" if payload is None else json.dumps(payload).encode()
        self.text = self.content.decode()

    def json(self) -> Any:
        return self.payload


class FakeSession:
    """Answers (method, path) from a table; a list answers once per call, in order."""

    def __init__(self, routes: dict[tuple[str, str], Any]) -> None:
        self.routes = routes
        self.calls: list[dict[str, Any]] = []

    def request(
        self, method: str, url: str, headers: dict[str, str], json: Any, timeout: int
    ) -> FakeResponse:
        path = url.removeprefix(API).split("?")[0]
        self.calls.append(
            {"method": method, "path": path, "auth": headers.get("Authorization"), "json": json}
        )
        answer = self.routes[(method, path)]
        if isinstance(answer, list):
            answer = answer.pop(0)
        return FakeResponse(*answer)

    def sent(self, method: str, path: str) -> list[Any]:
        return [
            call["json"] for call in self.calls if (call["method"], call["path"]) == (method, path)
        ]


class FakeSigner:
    def token(self, credentials: Any) -> str:
        return f"jwt-{credentials.app_id}"


@pytest.fixture
def keys(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """A key folder with credentials for every team and a denylist naming FORBIDDEN."""
    folder = tmp_path / "team-bots"
    folder.mkdir(mode=0o700)
    for number, team in enumerate(
        json.loads((APPS / "teams.json").read_text(encoding="utf-8"))["teams"], 1
    ):
        (folder / f"{team}.json").write_text(
            json.dumps({"app_id": number, "slug": f"dreamference-{team}"}), encoding="utf-8"
        )
        key = folder / f"{team}.pem"
        key.write_text("not a real key", encoding="utf-8")
        key.chmod(0o600)
    (folder / "denylist.txt").write_text(f"# one entry per line\n{FORBIDDEN}\n", encoding="utf-8")
    (tmp_path / "anonymity-denylist.txt").write_text(
        f"# personal names\n{PERSONAL}\nnode-[0-9]{{4}}\n", encoding="utf-8"
    )
    monkeypatch.setenv("DREAMFERENCE_TEAM_BOTS_DIR", str(folder))
    return folder


REAL_LOOKUP_TOKEN = as_team.GitHub.lookup_token


@pytest.fixture(autouse=True)
def no_gh_cli(monkeypatch: pytest.MonkeyPatch) -> None:
    """Keep every test off the real `gh`; the lookup tests restore REAL_LOOKUP_TOKEN."""
    monkeypatch.setattr(as_team.GitHub, "lookup_token", lambda self, team: None)


def github(routes: dict[tuple[str, str], Any]) -> tuple[Any, FakeSession]:
    session = FakeSession(routes)
    return as_team.GitHub(session=session, signer=FakeSigner()), session


def token_routes(app_id: int = 3, token: str = "agent-token") -> dict[tuple[str, str], Any]:
    return {
        ("GET", f"/repos/{REPO}/installation"): (200, {"id": 70 + app_id}),
        ("POST", f"/app/installations/{70 + app_id}/access_tokens"): (201, {"token": token}),
    }


def git(repo: Path, *args: str) -> str:
    return subprocess.run(
        ["git", *args], cwd=repo, check=True, capture_output=True, text=True
    ).stdout.strip()


@pytest.fixture
def repo(tmp_path: Path) -> Path:
    """A repository with one base commit, `a.txt`."""
    path = tmp_path / "repo"
    path.mkdir()
    git(path, "init", "-q", "-b", "main")
    git(path, "config", "user.name", "someone")
    git(path, "config", "user.email", "someone@example.com")
    (path / "a.txt").write_text("one\n", encoding="utf-8")
    git(path, "add", "a.txt")
    git(path, "commit", "-q", "-m", "base")
    return path


# The registry, the manifests and the code owners.


def test_there_are_fifteen_teams_each_with_a_minimal_manifest():
    registry = as_team.TeamRegistry()
    assert len(registry.teams) == 15
    assert sorted(path.stem for path in APPS.glob("*.json") if path.stem != "teams") == sorted(
        registry.teams
    )
    for team in registry.teams:
        manifest = registry.manifest(team)
        extra = {
            "quality": {"statuses": "write"},
            "release": {"workflows": "write", "actions": "write"},
        }.get(team, {})
        assert manifest["name"] == f"dreamference-{team}"
        assert len(manifest["name"]) <= 34
        assert manifest["default_permissions"] == {**BASE_PERMISSIONS, **extra}
        assert manifest["public"] is False
        assert manifest["default_events"] == []
        assert "hook_attributes" not in manifest
        assert manifest["url"] == "https://ragon.dreamference.ai"
        assert "not a person" in manifest["description"]
        assert registry.teams[team]["email"] == f"{team}@dreamference.ai"
        assert registry.teams[team]["peer"] in registry.teams
        assert registry.teams[team]["peer"] != team


def test_code_owners_name_only_the_teams_and_every_team_owns_something():
    registry = as_team.TeamRegistry()
    named = {owner for _pattern, owners in registry.code_owners.rules for owner in owners}
    assert named == {f"@dreamference/{team}" for team in registry.teams}


@pytest.mark.parametrize(
    ("path", "teams"),
    [
        ("anything-new.txt", {"quality"}),
        ("ragon-rs/src/lib.rs", {"agent"}),
        ("ragon-rs/src/night.rs", {"night-shift"}),
        ("ragon-rs/src/update.rs", {"release"}),
        ("ragon-rs/web/policy.json", {"security", "web", "desktop"}),
        ("codex-patches/0019-airgapped.patch", {"security", "agent"}),
        ("codex-patches/0001-something.patch", {"agent"}),
        ("dreamference/chat/desktop_runner.py", {"desktop"}),
        ("dreamference/chat/gmail_client.py", {"web"}),
        ("dreamference/chat/matrix_homeserver.py", {"messengers"}),
        ("dreamference/mcp_server/web_tools.py", {"web"}),
        ("dreamference/mcp_server/mcp_server.py", {"code-index"}),
        ("dreamference/vllm_server/model_gate.py", {"nodes", "models"}),
        ("ragon-engine", {"engine"}),
        ("specs/DREAMFERENCE_RELEASE_0.9.0.md", {"release"}),
        ("specs/DREAMFERENCE_MODELS.md", {"docs"}),
        ("scripts/swe_bench_compare.py", {"benchmarks"}),
        ("scripts/release_benchmark.py", {"release"}),
        ("scripts/as_team.py", {"quality"}),
        (".github/apps/engine.json", {"quality"}),
        (".github/workflows/release.yml", {"release", "security"}),
        ("tests/test_node.py", {"quality"}),
    ],
)
def test_the_last_matching_code_owners_line_wins(path: str, teams: set[str]):
    assert as_team.TeamRegistry().owning_teams(path) == teams


def test_individual_run_script_keeps_its_declared_owner():
    assert as_team.TeamRegistry().owning_teams("runs/4471.sh") == {"quality"}


def test_every_tracked_path_has_an_owner_of_its_own_or_from_its_folder():
    """R20: a new file inherits its folder's owner; only a folder with no owner fails."""
    owners = as_team.TeamRegistry().code_owners
    unnamed = [path for path in git(ROOT, "ls-files").splitlines() if not owners.has_owner(path)]
    assert unnamed == [], "no owner for the folder: add a line in .github/apps/CODEOWNERS"


def test_the_owner_check_of_every_tracked_path_is_fast():
    """Bug #2441: the check compiled a regex per path and rule; it took 36 s here, 600 s+ on a loaded Mac."""
    import time

    owners = as_team.TeamRegistry().code_owners
    paths = git(ROOT, "ls-files").splitlines()
    started = time.process_time()
    for path in paths:
        owners.has_owner(path)
    assert time.process_time() - started < 8


def test_a_new_file_inherits_the_owner_of_its_folder():
    owners = as_team.CodeOwners.parse(
        "*  @o/quality\n/docs/  @o/docs\n/scripts/a.py  @o/benchmarks\n"
    )
    assert owners.folder_owners("docs/new/file.md") == ("@o/docs",)
    assert owners.folder_owners("scripts/new.py") == ("@o/benchmarks",)
    assert owners.has_owner("scripts/new.py")
    assert not owners.has_owner("elsewhere/new.py")
    assert not owners.has_owner("top_level_new.py")


def test_reviewers_are_the_other_owning_teams_or_the_authors_peer():
    registry = as_team.TeamRegistry()
    assert registry.required_reviewers("agent", ["ragon-rs/src/lib.rs"]) == {"security"}
    assert registry.required_reviewers(
        "agent", ["ragon-rs/src/lib.rs", "ragon-rs/src/night.rs"]
    ) == {"night-shift"}
    assert registry.required_reviewers(None, ["ragon-rs/src/night.rs"]) == {"night-shift"}
    assert registry.required_reviewers("quality", ["tests/test_node.py"]) == {"docs"}


def test_an_unknown_team_is_refused():
    with pytest.raises(as_team.Refusal, match="not a team"):
        as_team.TeamRegistry().check("marketing")


# The guard.


def test_the_guard_strips_trailers_and_generated_lines(
    keys: Path, capsys: pytest.CaptureFixture[str]
):
    message = (
        "Fix the gate\n\nThe body stays.\n"
        "The reference generated by scripts/gen_admin_reference.py stays too.\n\n"
        "Co-Authored-By: Someone <someone@example.com>\n"
        "Some-Session: https://example.com/session\n"
        "Generated with a tool\n"
        "\U0001f916 Generated with a tool\n"
    )
    assert as_team.MessageGuard().clean(message) == (
        "Fix the gate\n\nThe body stays.\n"
        "The reference generated by scripts/gen_admin_reference.py stays too."
    )
    assert capsys.readouterr().err.count("stripped:") == 4


def test_the_guard_refuses_a_denylisted_word_in_any_case(keys: Path):
    guard = as_team.MessageGuard()
    with pytest.raises(as_team.Refusal, match=r"denylist\.txt line 2"):
        guard.clean(f"Built with {FORBIDDEN.lower()}")
    with pytest.raises(as_team.Refusal, match="reword"):
        guard.clean(f"title\n\nsee {FORBIDDEN.upper()}.")
    assert guard.clean(f"the {FORBIDDEN}ian calendar") == f"the {FORBIDDEN}ian calendar"


def test_the_anonymity_list_is_read_too_and_its_entries_are_never_echoed(keys: Path):
    guard = as_team.MessageGuard()
    with pytest.raises(as_team.Refusal) as refused:
        guard.clean(f"measured on {PERSONAL.lower()}'s laptop")
    assert "anonymity-denylist.txt line 2" in str(refused.value)
    assert PERSONAL.lower() not in str(refused.value).lower()
    with pytest.raises(as_team.Refusal, match="line 3"):
        guard.clean("ran on node-1234 overnight")
    assert guard.clean("ran on node-12345") == "ran on node-12345"


def test_an_entry_that_is_not_a_regular_expression_is_matched_literally(keys: Path):
    (keys.parent / "anonymity-denylist.txt").write_text("c++(\n", encoding="utf-8")
    with pytest.raises(as_team.Refusal):
        as_team.MessageGuard().clean("written in c++( today")


@pytest.mark.parametrize("missing", ["team-bots/denylist.txt", "anonymity-denylist.txt"])
def test_the_guard_refuses_everything_without_both_lists(keys: Path, missing: str):
    (keys.parent / missing).unlink()
    with pytest.raises(as_team.Refusal, match="no denylist"):
        as_team.MessageGuard().clean("an innocent message")


def test_a_branch_name_is_checked_too(keys: Path):
    guard = as_team.MessageGuard()
    assert guard.name("docs/organisation") == "docs/organisation"
    with pytest.raises(as_team.Refusal, match="branch name"):
        guard.name(f"{FORBIDDEN.lower()}/organisation")


# Credentials and tokens.


def test_a_key_others_can_read_is_refused(keys: Path):
    if os.name == "nt":
        subprocess.run(
            ["icacls", str(keys / "engine.pem"), "/grant", "*S-1-1-0:(R)"],
            check=True,
            capture_output=True,
        )
    else:
        (keys / "engine.pem").chmod(0o644)
    with pytest.raises(as_team.Refusal, match="chmod go="):
        as_team.AppCredentials.load("engine")


def test_registration_stores_the_key_private_and_never_overwrites(tmp_path: Path):
    folder = tmp_path / "fresh"
    conversion = {"id": 42, "slug": "dreamference-engine", "pem": "PEM"}
    stored = as_team.AppCredentials.store("engine", conversion, folder)
    assert stored.app_id == 42
    if os.name == "nt":
        as_team.AppCredentials.private(folder / "engine.pem")
        as_team.AppCredentials.private(folder)
    else:
        assert (folder / "engine.pem").stat().st_mode & 0o777 == 0o600
        assert folder.stat().st_mode & 0o777 == 0o700
    assert json.loads((folder / "engine.json").read_text()) == {
        "app_id": 42,
        "slug": "dreamference-engine",
    }
    with pytest.raises(as_team.Refusal, match="exists"):
        as_team.AppCredentials.store("engine", conversion, folder)


def test_the_token_is_minted_for_one_repository_and_cached(keys: Path):
    client, session = github(token_routes())
    assert client.installation_token("agent", REPO) == "agent-token"
    assert client.installation_token("agent", REPO) == "agent-token"
    assert len(session.calls) == 2
    assert session.calls[0]["auth"] == "Bearer jwt-3"
    assert session.sent("POST", "/app/installations/73/access_tokens") == [
        {"repositories": ["ragon"]}
    ]


def test_the_commit_email_uses_the_bot_users_id(keys: Path, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.setattr(as_team.GitHub, "lookup_token", REAL_LOOKUP_TOKEN)
    monkeypatch.setattr(
        as_team.subprocess,
        "run",
        lambda *a, **k: subprocess.CompletedProcess(a, 0, stdout="gh-token\n", stderr=""),
    )
    client, session = github({("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 123})})
    expected = (
        "dreamference-engine[bot]",
        "123+dreamference-engine[bot]@users.noreply.github.com",
    )
    assert client.identity("engine") == expected
    assert session.calls[0]["auth"] == "Bearer gh-token"
    # The second lookup is answered from the cache: no network call, file is private.
    assert client.identity("engine") == expected
    assert len(session.calls) == 1
    if os.name == "nt":
        as_team.AppCredentials.private(keys / "identities.json")
    else:
        assert (keys / "identities.json").stat().st_mode & 0o777 == 0o600


def test_the_identity_lookup_falls_back_to_the_app_jwt(keys: Path, monkeypatch: pytest.MonkeyPatch):
    monkeypatch.setattr(as_team.GitHub, "lookup_token", REAL_LOOKUP_TOKEN)

    def no_gh(*_a, **_k):
        raise FileNotFoundError("gh")

    monkeypatch.setattr(as_team.subprocess, "run", no_gh)
    client, session = github({("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 5})})
    client.identity("engine")
    assert session.calls[0]["auth"] is not None


@pytest.mark.skipif(shutil.which("openssl") is None, reason="JwtSigner shells out to openssl")
def test_the_json_web_token_is_signed_with_the_apps_key(tmp_path: Path):
    key, public = tmp_path / "app.pem", tmp_path / "app.pub"
    subprocess.run(
        [
            "openssl",
            "genpkey",
            "-algorithm",
            "RSA",
            "-pkeyopt",
            "rsa_keygen_bits:2048",
            "-out",
            str(key),
        ],
        check=True,
        capture_output=True,
    )
    subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-out", str(public)], check=True)
    credentials = as_team.AppCredentials(7, "dreamference-engine", key)
    token = as_team.JwtSigner(clock=lambda: 1_000_000).token(credentials)
    header, claims, signature = token.split(".")
    padded = claims + "=" * (-len(claims) % 4)
    assert json.loads(base64.urlsafe_b64decode(padded)) == {
        "iat": 999_940,
        "exp": 1_000_540,
        "iss": "7",
    }
    (tmp_path / "sig").write_bytes(
        base64.urlsafe_b64decode(signature + "=" * (-len(signature) % 4))
    )
    verified = subprocess.run(
        ["openssl", "dgst", "-sha256", "-verify", str(public), "-signature", str(tmp_path / "sig")],
        input=f"{header}.{claims}".encode(),
        capture_output=True,
    )
    assert verified.returncode == 0


# Publishing.


@pytest.mark.parametrize("operation", ["commit", "publish_api", "publish_git"])
def test_bots_cannot_commit_or_publish_the_owner_dependency_approval_ledger(
    repo: Path, keys: Path, operation: str
):
    base = git(repo, "rev-parse", "HEAD")
    ledger = repo / ".github/dependency-count-approvals.json"
    ledger.parent.mkdir(exist_ok=True)
    ledger.write_text("[]\n", encoding="utf-8")
    git(repo, "add", str(ledger))
    client, session = github({})
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    if operation != "commit":
        git(repo, "commit", "-qm", "Fixture ledger")
        git(repo, "rm", "-q", str(ledger))
        git(repo, "commit", "-qm", "Remove fixture ledger")
    with pytest.raises(as_team.Refusal, match=r"owner.*dependency-count-approvals"):
        if operation == "commit":
            publisher.commit("security", "Fixture ledger")
        else:
            getattr(publisher, operation)("security", REPO, "work", base)
    assert not session.calls


def test_publishing_replays_the_series_as_signed_bot_commits(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    (repo / "b.txt").write_text("new\n", encoding="utf-8")
    git(repo, "add", "a.txt", "b.txt")
    git(
        repo,
        "commit",
        "-q",
        "-m",
        "Change a, add b\n\nWhy.\n\nCo-Authored-By: Someone <s@example.com>",
    )
    git(repo, "rm", "-q", "a.txt")
    git(repo, "commit", "-q", "-m", "Remove a")
    routes = {
        **token_routes(),
        ("GET", f"/repos/{REPO}/git/ref/heads/work"): (404, {"message": "Not Found"}),
        ("GET", f"/repos/{REPO}/git/commits/{base}"): (200, {"tree": {"sha": "base-tree"}}),
        ("POST", f"/repos/{REPO}/git/refs"): (201, {"ref": "refs/heads/work"}),
        ("POST", "/graphql"): [
            (200, {"data": {"createCommitOnBranch": {"commit": {"oid": "c1", "url": ""}}}}),
            (200, {"data": {"createCommitOnBranch": {"commit": {"oid": "c2", "url": ""}}}}),
        ],
        ("GET", f"/repos/{REPO}/git/commits/c2"): (
            200,
            {"tree": {"sha": git(repo, "rev-parse", "HEAD^{tree}")}},
        ),
    }
    client, session = github(routes)
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    assert publisher.publish_api("agent", REPO, "work", base) == "c2"
    assert session.sent("POST", f"/repos/{REPO}/git/refs") == [
        {"ref": "refs/heads/work", "sha": base}
    ]
    first, second = (call["variables"]["input"] for call in session.sent("POST", "/graphql"))
    assert first["message"] == {"headline": "Change a, add b", "body": "Why."}
    assert first["expectedHeadOid"] == base
    contents = {
        item["path"]: base64.b64decode(item["contents"])
        for item in first["fileChanges"]["additions"]
    }
    assert contents == {"a.txt": b"two\n", "b.txt": b"new\n"}
    assert second["fileChanges"] == {"additions": [], "deletions": [{"path": "a.txt"}]}
    assert second["expectedHeadOid"] == "c1"


def test_an_executable_is_refused_before_anything_is_sent(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "run.sh").write_text("#!/bin/sh\n", encoding="utf-8")
    (repo / "run.sh").chmod(0o755)
    git(repo, "add", "run.sh")
    git(repo, "update-index", "--chmod=+x", "run.sh")
    git(repo, "commit", "-q", "-m", "Add a script")
    client, session = github({})
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    with pytest.raises(as_team.Refusal, match="--via git"):
        publisher.publish_api("agent", REPO, "work", base)
    assert session.calls == []


def test_a_denylisted_message_is_refused_before_anything_is_sent(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "commit", "-q", "-am", f"Thanks to {FORBIDDEN}")
    client, session = github({})
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    with pytest.raises(as_team.Refusal, match="reword"):
        publisher.publish_api("agent", REPO, "work", base)
    assert session.calls == []


def test_a_branch_whose_tree_differs_from_the_base_is_not_extended(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "commit", "-q", "-am", "Change a")
    routes = {
        **token_routes(),
        ("GET", f"/repos/{REPO}/git/ref/heads/work"): (200, {"object": {"sha": "remote"}}),
        ("GET", f"/repos/{REPO}/git/commits/remote"): (200, {"tree": {"sha": "some-other-tree"}}),
    }
    client, session = github(routes)
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    with pytest.raises(as_team.Refusal, match="rebase"):
        publisher.publish_api("agent", REPO, "work", base)
    assert session.sent("POST", "/graphql") == []


def test_a_bot_commit_carries_the_bots_identity_in_utc(keys: Path, repo: Path):
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "add", "a.txt")
    client, _session = github({("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 9})})
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    when = datetime(2020, 10, 20, 9, 30, tzinfo=UTC)
    publisher.commit("engine", "Tune\n\nCo-Authored-By: X <x@example.com>\n", now=when)
    shown = git(repo, "log", "-1", "--format=%an|%ae|%cn|%ce|%ad|%cd|%B", "--date=iso")
    email = "9+dreamference-engine[bot]@users.noreply.github.com"
    stamp = "2020-10-20 09:30:00 +0000"
    assert (
        shown
        == f"dreamference-engine[bot]|{email}|dreamference-engine[bot]|{email}|{stamp}|{stamp}|Tune"
    )


def trailer_publisher(repo: Path) -> as_team.Publisher:
    (repo / "a.txt").write_text("trailer\n", encoding="utf-8")
    git(repo, "add", "a.txt")
    client, _session = github({("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 9})})
    return as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())


def test_made_with_adds_the_trailer_once_and_last(keys: Path, repo: Path):
    publisher = trailer_publisher(repo)
    publisher.commit("engine", "Tune\n\nBody\n\nMade-with: ragon\n", made_with="ragon")
    assert git(repo, "log", "-1", "--format=%B").strip() == "Tune\n\nBody\n\nMade-with: ragon"


def test_made_with_goes_after_the_body_with_one_blank_line(keys: Path, repo: Path):
    trailer_publisher(repo).commit("engine", "Tune\n\nBody", made_with="ragon")
    assert git(repo, "log", "-1", "--format=%B").strip() == "Tune\n\nBody\n\nMade-with: ragon"


def test_made_with_refuses_other_values(keys: Path, repo: Path):
    with pytest.raises(as_team.Refusal):
        trailer_publisher(repo).commit("engine", "Tune", made_with="other")


def test_no_trailer_by_default(keys: Path, repo: Path):
    trailer_publisher(repo).commit("engine", "Tune")
    assert "Made-with" not in git(repo, "log", "-1", "--format=%B")


def test_ragon_tokens_and_made_with_go_last_tokens_first_once(keys: Path, repo: Path):
    message = "Tune\n\nBody\n\nMade-with: ragon\nRagon-Tokens: 5\n"
    trailer_publisher(repo).commit("engine", message, made_with="ragon", ragon_tokens=1200)
    shown = git(repo, "log", "-1", "--format=%B").strip()
    assert shown == "Tune\n\nBody\n\nRagon-Tokens: 1200\nMade-with: ragon"


def test_ragon_tokens_zero_alone_is_allowed(keys: Path, repo: Path):
    trailer_publisher(repo).commit("engine", "Tune", ragon_tokens=0)
    assert git(repo, "log", "-1", "--format=%B").strip() == "Tune\n\nRagon-Tokens: 0"


def test_ragon_tokens_refuses_negative_and_is_absent_by_default(keys: Path, repo: Path):
    with pytest.raises(as_team.Refusal):
        trailer_publisher(repo).commit("engine", "Tune", ragon_tokens=-1)
    trailer_publisher(repo).commit("engine", "Tune")
    assert "Ragon-Tokens" not in git(repo, "log", "-1", "--format=%B")


def test_the_reader_yields_tokens_and_made_with_per_commit(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD").strip()
    trailer_publisher(repo).commit("engine", "One", ragon_tokens=7, made_with="ragon")
    (repo / "a.txt").write_text("again\n", encoding="utf-8")
    git(repo, "add", "a.txt")
    trailer_publisher_commit = as_team.Publisher(
        github({("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 9})})[0],
        as_team.Git(repo),
        as_team.MessageGuard(),
    )
    trailer_publisher_commit.commit("engine", "Two")
    rows = as_team.ragon_trailers(as_team.Git(repo), f"{base}..HEAD")
    assert [(tokens, made) for _sha, tokens, made in rows] == [(None, False), (7, True)]


BOT_EMAIL = "9+dreamference-engine[bot]@users.noreply.github.com"


class HasSession(FakeSession):
    """A FakeSession whose HEAD /commits/<sha> answers 200 for the shas in `has`, else 404."""

    def __init__(self, routes: dict[tuple[str, str], Any], has: set[str]) -> None:
        super().__init__(routes)
        self.has = has

    def request(
        self, method: str, url: str, headers: dict[str, str], json: Any, timeout: int
    ) -> FakeResponse:
        path = url.removeprefix(API).split("?")[0]
        if method == "HEAD":
            self.calls.append({"method": method, "path": path, "auth": None, "json": None})
            found = path.rsplit("/", 1)[1] in self.has
            return FakeResponse(200, None) if found else FakeResponse(404, {"message": "Not Found"})
        return super().request(method, url, headers, json, timeout)


def reauthoring(
    repo: Path, has: set[str], monkeypatch: pytest.MonkeyPatch
) -> tuple[Any, list[str]]:
    """A Publisher over `repo` whose pushes are recorded (the pushed shas) instead of sent."""
    routes = {
        ("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 9}),
        **token_routes(1, "secret-token"),
    }
    session = HasSession(routes, has)
    client = as_team.GitHub(session=session, signer=FakeSigner())
    pushed: list[str] = []
    real_run = as_team.Git.run

    def run(
        self: Any, *args: str, env: dict[str, str] | None = None, stdin: bytes | None = None
    ) -> bytes:
        if args[0] == "push":
            pushed.append(args[2].split(":")[0])
            return b""
        return real_run(self, *args, env=env, stdin=stdin)

    monkeypatch.setattr(as_team.Git, "run", run)
    return as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard()), pushed


def person_commit(repo: Path, text: str, message: str, date: str) -> str:
    (repo / "a.txt").write_text(text, encoding="utf-8")
    env = {**os.environ, "GIT_AUTHOR_DATE": date, "GIT_COMMITTER_DATE": date}
    subprocess.run(
        ["git", "commit", "-q", "-am", message], cwd=repo, check=True, env=env, capture_output=True
    )
    return git(repo, "rev-parse", "HEAD")


def instant(text: str) -> datetime:
    """A git strict-ISO date as an instant: newer git prints UTC as "Z", older as "+00:00"."""
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


@pytest.mark.parametrize("text", ["2020-01-02T03:04:05+00:00", "2020-01-02T03:04:05Z"])
def test_instant_reads_both_git_renderings_of_utc(text: str):
    assert instant(text) == datetime(2020, 1, 2, 3, 4, 5, tzinfo=UTC)


def test_a_series_by_another_identity_is_pushed_re_authored_as_the_bot(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    first = person_commit(
        repo, "two\n", "First\n\nCo-Authored-By: X <x@example.com>", "2020-01-02T03:04:05+00:00"
    )
    second = person_commit(repo, "three\n", "Second", "2020-01-03T03:04:05+00:00")
    publisher, pushed = reauthoring(repo, {base}, monkeypatch)
    publisher.publish_git("engine", REPO, "work", base, second)
    [new_head] = pushed
    login = "dreamference-engine[bot]"
    rebuilt = git(repo, "rev-list", "--reverse", f"{base}..{new_head}").split()
    for new, old, date in zip(rebuilt, (first, second), ("2020-01-02", "2020-01-03"), strict=True):
        shown = git(repo, "log", "-1", "--format=%an|%ae|%cn|%ce|%aI|%cI|%T", new)
        name, email, cname, cemail, authored, committed, tree = shown.split("|")
        assert (name, email, cname, cemail) == (login, BOT_EMAIL, login, BOT_EMAIL)
        stamp = instant(f"{date}T03:04:05+00:00")
        assert instant(authored) == instant(committed) == stamp
        assert tree == git(repo, "rev-parse", f"{old}^{{tree}}")
    assert git(repo, "rev-parse", f"{new_head}~2") == base
    assert git(repo, "log", "-1", "--format=%B", f"{new_head}~1").strip() == "First"


def test_the_rewrite_is_deterministic_and_chained_branches_share_commits(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    lane_a = person_commit(repo, "two\n", "A", "2020-01-02T03:04:05+00:00")
    lane_b = person_commit(repo, "three\n", "B", "2020-01-03T03:04:05+00:00")
    publisher, pushed = reauthoring(repo, {base}, monkeypatch)
    publisher.publish_git("engine", REPO, "a", base, lane_a)
    publisher.publish_git("engine", REPO, "a", base, lane_a)
    assert pushed[0] == pushed[1]
    # lane_b is chained on lane_a, which GitHub lacks: the walk finds `base` and re-authors A too.
    publisher.publish_git("engine", REPO, "b", lane_a, lane_b)
    assert git(repo, "rev-parse", f"{pushed[2]}~1") == pushed[0]


def merged_series(repo: Path) -> tuple[str, str, str, str]:
    """Return (base, side, merge, head): a side branch merged into main, then one more commit."""
    base = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "-b", "side")
    (repo / "b.txt").write_text("side\n", encoding="utf-8")
    env = {**os.environ, "GIT_AUTHOR_DATE": "2020-01-02T03:04:05+00:00"}
    env["GIT_COMMITTER_DATE"] = env["GIT_AUTHOR_DATE"]
    git(repo, "add", "b.txt")
    subprocess.run(["git", "commit", "-q", "-m", "Side"], cwd=repo, check=True, env=env)
    side = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "main")
    person_commit(repo, "two\n", "Main", "2020-01-03T03:04:05+00:00")
    env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = "2020-01-04T03:04:05+00:00"
    subprocess.run(
        ["git", "merge", "-q", "--no-ff", "-m", "Merge side", "side"],
        cwd=repo,
        check=True,
        env=env,
        capture_output=True,
    )
    merge = git(repo, "rev-parse", "HEAD")
    head = person_commit(repo, "three\n", "After", "2020-01-05T03:04:05+00:00")
    return base, side, merge, head


def test_a_merge_in_the_series_is_re_authored_with_both_parents_mapped(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base, side, merge, head = merged_series(repo)
    publisher, pushed = reauthoring(repo, {base}, monkeypatch)
    publisher.publish_git("engine", REPO, "work", base, head)
    publisher.publish_git("engine", REPO, "work", base, head)
    assert pushed[0] == pushed[1]
    old = git(repo, "rev-list", "--topo-order", "--reverse", f"{base}..{head}").split()
    new = git(repo, "rev-list", "--topo-order", "--reverse", f"{base}..{pushed[0]}").split()
    assert len(old) == len(new) == 4
    for before, after in zip(old, new, strict=True):
        assert git(repo, "rev-parse", f"{before}^{{tree}}") == git(
            repo, "rev-parse", f"{after}^{{tree}}"
        )
        assert "[bot]" in git(repo, "log", "-1", "--format=%an|%cn", after)
    rebuilt_merge = new[old.index(merge)]
    rebuilt_side = new[old.index(side)]
    parents = git(repo, "rev-list", "--parents", "-n", "1", rebuilt_merge).split()[1:]
    assert len(parents) == 2 and rebuilt_side in parents
    assert not {side, merge} & set(new)


def outside_parent_series(repo: Path) -> tuple[str, str, str, str]:
    """Return (base, old_side, start, merge): merge's second parent is behind `start`, outside start..merge."""
    base = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "-b", "side")
    (repo / "b.txt").write_text("1\n", encoding="utf-8")
    git(repo, "add", "b.txt")
    subprocess.run(["git", "commit", "-q", "-m", "Side one"], cwd=repo, check=True)
    old_side = git(repo, "rev-parse", "HEAD")
    (repo / "b.txt").write_text("2\n", encoding="utf-8")
    subprocess.run(["git", "commit", "-q", "-am", "Side two"], cwd=repo, check=True)
    start = git(repo, "rev-parse", "HEAD")
    git(repo, "checkout", "-q", "main")
    person_commit(repo, "two\n", "Main", "2020-01-03T03:04:05+00:00")
    subprocess.run(
        ["git", "merge", "-q", "--no-ff", "-m", "Merge", old_side],
        cwd=repo,
        check=True,
        capture_output=True,
    )
    return base, old_side, start, git(repo, "rev-parse", "HEAD")


def test_a_merge_parent_outside_the_series_is_kept_when_github_has_it(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base, old_side, start, merge = outside_parent_series(repo)
    publisher, pushed = reauthoring(repo, {base, old_side, start}, monkeypatch)
    publisher.publish_git("engine", REPO, "work", start, merge)
    [new_head] = pushed
    parents = git(repo, "rev-list", "--parents", "-n", "1", new_head).split()[1:]
    assert len(parents) == 2 and old_side in parents
    assert git(repo, "rev-parse", f"{new_head}^{{tree}}") == git(
        repo, "rev-parse", f"{merge}^{{tree}}"
    )


def test_a_merge_parent_outside_the_series_that_github_lacks_is_refused(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base, old_side, start, merge = outside_parent_series(repo)
    publisher, pushed = reauthoring(repo, {base, start}, monkeypatch)
    with pytest.raises(as_team.Refusal, match=old_side[:12]):
        publisher.publish_git("engine", REPO, "work", start, merge)
    assert pushed == []


def test_a_base_github_lacks_with_no_known_ancestor_is_refused(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    head = person_commit(repo, "two\n", "A", "2020-01-02T03:04:05+00:00")
    publisher, pushed = reauthoring(repo, set(), monkeypatch)
    with pytest.raises(as_team.Refusal, match="GitHub has neither"):
        publisher.publish_git("engine", REPO, "work", base, head)
    assert pushed == []


def test_a_message_that_cleans_to_nothing_is_refused(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    head = person_commit(
        repo, "two\n", "Co-Authored-By: X <x@example.com>", "2020-01-02T03:04:05+00:00"
    )
    publisher, pushed = reauthoring(repo, {base}, monkeypatch)
    with pytest.raises(as_team.Refusal, match="message is empty"):
        publisher.publish_git("engine", REPO, "work", base, head)
    assert pushed == []


def test_a_publish_leaves_the_local_branch_and_its_reflog_alone(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    head = person_commit(repo, "two\n", "A", "2020-01-02T03:04:05+00:00")
    before = (git(repo, "rev-parse", "main"), git(repo, "reflog", "show", "main"))
    publisher, _pushed = reauthoring(repo, {base}, monkeypatch)
    publisher.publish_git("engine", REPO, "work", base, head)
    assert (git(repo, "rev-parse", "main"), git(repo, "reflog", "show", "main")) == before
    assert before[0] == head


def test_a_push_passes_the_token_in_the_environment_only(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "add", "a.txt")
    routes = {
        ("GET", "/users/dreamference-engine%5Bbot%5D"): (200, {"id": 9}),
        **token_routes(1, "secret-token"),
    }
    session = HasSession(routes, {base})
    client = as_team.GitHub(session=session, signer=FakeSigner())
    publisher = as_team.Publisher(client, as_team.Git(repo), as_team.MessageGuard())
    publisher.commit("engine", "Tune")
    pushes: list[tuple[tuple[str, ...], dict[str, str]]] = []
    real_run = as_team.Git.run

    def run(
        self: Any, *args: str, env: dict[str, str] | None = None, stdin: bytes | None = None
    ) -> bytes:
        if args[0] == "push":
            pushes.append((args, env or {}))
            return b""
        return real_run(self, *args, env=env, stdin=stdin)

    monkeypatch.setattr(as_team.Git, "run", run)
    publisher.publish_git("engine", REPO, "work", base)
    [(args, env)] = pushes
    assert args[:2] == ("push", f"https://github.com/{REPO}.git")
    assert args[2].endswith(":refs/heads/work")
    assert not any("secret-token" in arg for arg in args)
    expected = base64.b64encode(b"x-access-token:secret-token").decode()
    assert env["GIT_CONFIG_VALUE_0"] == f"AUTHORIZATION: basic {expected}"


# Pull requests, reviews, the gate.


def pull_routes(
    author: str, files: list[str], reviews: list[dict[str, Any]]
) -> dict[tuple[str, str], Any]:
    return {
        ("GET", f"/repos/{REPO}/pulls/5"): (
            200,
            {"user": {"login": author}, "head": {"sha": "head"}, "title": "T", "body": "B"},
        ),
        ("GET", f"/repos/{REPO}/pulls/5/files"): (200, [{"filename": name} for name in files]),
        ("GET", f"/repos/{REPO}/pulls/5/reviews"): (200, reviews),
    }


def test_a_pull_request_is_opened_with_a_guarded_body(keys: Path):
    routes = {
        **token_routes(),
        ("POST", f"/repos/{REPO}/pulls"): (201, {"number": 5, "html_url": "u"}),
    }
    client, session = github(routes)
    pulls = as_team.PullRequests(client, as_team.TeamRegistry(), as_team.MessageGuard())
    pulls.open("agent", REPO, "work", "main", "Title", "Body\n\nCo-Authored-By: X <x@example.com>")
    assert session.sent("POST", f"/repos/{REPO}/pulls") == [
        {"title": "Title", "head": "work", "base": "main", "body": "Body"}
    ]
    with pytest.raises(as_team.Refusal, match="reword"):
        pulls.open("agent", REPO, "work", "main", f"{FORBIDDEN} title", "")


def test_a_team_does_not_review_its_own_pull_request(keys: Path):
    routes = {
        **token_routes(),
        **pull_routes("dreamference-agent[bot]", ["ragon-rs/src/lib.rs"], []),
    }
    client, _session = github(routes)
    pulls = as_team.PullRequests(client, as_team.TeamRegistry(), as_team.MessageGuard())
    with pytest.raises(as_team.Refusal, match="own pull request"):
        pulls.review("agent", REPO, 5, "APPROVE", "")


def test_a_review_approves_the_current_head(keys: Path):
    routes = {
        **token_routes(11, "security-token"),
        **pull_routes("dreamference-agent[bot]", ["ragon-rs/src/lib.rs"], []),
        ("POST", f"/repos/{REPO}/pulls/5/reviews"): (200, {"state": "APPROVED"}),
    }
    client, session = github(routes)
    pulls = as_team.PullRequests(client, as_team.TeamRegistry(), as_team.MessageGuard())
    pulls.review("security", REPO, 5, "APPROVE", "")
    assert session.sent("POST", f"/repos/{REPO}/pulls/5/reviews") == [
        {"commit_id": "head", "event": "APPROVE"}
    ]


def gate(reviews: list[dict[str, Any]]) -> tuple[tuple[str, str], FakeSession]:
    files = ["ragon-rs/src/lib.rs", "ragon-rs/src/night.rs"]
    routes = {
        **token_routes(15, "quality-token"),
        **pull_routes("dreamference-agent[bot]", files, reviews),
        ("POST", f"/repos/{REPO}/statuses/head"): (201, {}),
    }
    client, session = github(routes)
    pulls = as_team.PullRequests(client, as_team.TeamRegistry(), as_team.MessageGuard())
    return pulls.gate(REPO, 5), session


def review_by(team: str, state: str, commit: str = "head") -> dict[str, Any]:
    return {"user": {"login": f"dreamference-{team}[bot]"}, "state": state, "commit_id": commit}


def test_the_gate_passes_only_when_every_required_team_approved_the_head(keys: Path):
    (state, description), session = gate([review_by("night-shift", "APPROVED", "older")])
    assert (state, description) == ("pending", "waiting for: night-shift")
    (state, _description), session = gate([review_by("night-shift", "APPROVED")])
    assert state == "success"
    status = session.sent("POST", f"/repos/{REPO}/statuses/head")
    assert status == [
        {"state": "success", "context": "team-review", "description": "approved by: night-shift"}
    ]
    assert session.calls[-1]["auth"] == "Bearer quality-token"


def test_the_gate_fails_while_a_team_requests_changes(keys: Path):
    (state, description), _session = gate(
        [review_by("night-shift", "APPROVED"), review_by("security", "CHANGES_REQUESTED")]
    )
    assert (state, description) == ("failure", "changes requested by: security")


def test_a_later_approval_replaces_a_request_for_changes(keys: Path):
    (state, _description), _session = gate(
        [review_by("night-shift", "CHANGES_REQUESTED"), review_by("night-shift", "APPROVED")]
    )
    assert state == "success"


def test_a_merge_squashes_with_the_guarded_title(keys: Path):
    routes = {
        **token_routes(),
        **pull_routes("dreamference-agent[bot]", [], []),
        ("PUT", f"/repos/{REPO}/pulls/5/merge"): (200, {"sha": "merged"}),
    }
    client, session = github(routes)
    pulls = as_team.PullRequests(client, as_team.TeamRegistry(), as_team.MessageGuard())
    assert pulls.merge("agent", REPO, 5) == {"sha": "merged"}
    assert session.sent("PUT", f"/repos/{REPO}/pulls/5/merge") == [
        {"merge_method": "squash", "sha": "head", "commit_title": "T (#5)", "commit_message": "B"}
    ]


# Registration and the command line.


def test_the_registration_form_posts_the_manifest_to_the_organisation(keys: Path):
    client, _session = github({})
    form = as_team.ManifestRegistration(client, as_team.TeamRegistry()).form(
        "engine", "http://node-a.local:5000/t/callback", "engine.s1"
    )
    assert (
        'action="https://github.com/organizations/dreamference/settings/apps/new?state=engine.s1"'
        in form
    )
    assert "&quot;redirect_url&quot;: &quot;http://node-a.local:5000/t/callback&quot;" in form
    assert "&quot;name&quot;: &quot;dreamference-engine&quot;" in form


NAMES = ["node-a.local:5000", "192.0.2.7:5000"]


def site(
    tmp_path: Path, routes: dict[tuple[str, str], Any] | None = None
) -> tuple[Any, FakeSession]:
    client, session = github(routes or {})
    registration = as_team.ManifestRegistration(client, as_team.TeamRegistry())
    return as_team.RegistrationSite(
        registration, ["quality", "docs"], NAMES, "tok", tmp_path / "k"
    ), session


def test_the_phone_page_answers_only_under_its_token_and_its_two_names(tmp_path: Path):
    page, _session = site(tmp_path)
    assert page.handle("/tok/", "node-a.local:5000")[0] == 200
    assert page.handle("/tok/", "192.0.2.7:5000")[0] == 200
    assert page.handle("/tok/", "evil.example:5000")[0] == 404
    assert page.handle("/", "node-a.local:5000")[0] == 404
    assert page.handle("/other/", "node-a.local:5000")[0] == 404


def test_the_phone_page_sends_github_back_by_the_name_the_phone_used(tmp_path: Path):
    page, _session = site(tmp_path)
    by_name = page.handle("/tok/", "node-a.local:5000")[2]
    by_address = page.handle("/tok/", "192.0.2.7:5000")[2]
    assert "http://node-a.local:5000/tok/callback" in by_name
    assert "http://192.0.2.7:5000/tok/callback" in by_address
    assert 'name="viewport"' in by_name
    assert by_name.count("<form") == 2
    assert "http://node-a.local:5000/tok/" in by_name and "http://192.0.2.7:5000/tok/" in by_name


def test_the_callback_stores_the_app_and_spends_its_state(tmp_path: Path):
    answer = {"id": 41, "slug": "dreamference-quality", "pem": "PEM"}
    page, _session = site(tmp_path, {("POST", "/app-manifests/c1/conversions"): (201, answer)})
    page.handle("/tok/", "node-a.local:5000")
    state = page.state_for("quality")
    status, headers, _body = page.handle(
        f"/tok/callback?code=c1&state={state}", "node-a.local:5000"
    )
    assert (status, headers) == (303, {"Location": "/tok/"})
    if os.name == "nt":
        as_team.AppCredentials.private(tmp_path / "k" / "quality.pem")
    else:
        assert (tmp_path / "k" / "quality.pem").stat().st_mode & 0o777 == 0o600
    assert "✅ app 41" in page.handle("/tok/", "node-a.local:5000")[2]
    assert not page.finished
    page.handle(f"/tok/callback?code=c1&state={state}", "node-a.local:5000")
    assert "spent" in page.problem


def test_the_page_lists_a_registered_team_as_done(tmp_path: Path):
    as_team.AppCredentials.store(
        "docs", {"id": 5, "slug": "dreamference-docs", "pem": "P"}, tmp_path / "k"
    )
    page, _session = site(tmp_path)
    assert "docs" in page.done and "quality" not in page.done
    assert page.handle("/tok/", "node-a.local:5000")[2].count("<form") == 1


def test_the_lan_address_is_the_routes_source_and_sends_nothing(monkeypatch: pytest.MonkeyPatch):
    seen: list[Any] = []

    class Probe:
        def __init__(self, family: int, kind: int) -> None:
            seen.append(kind)

        def connect(self, peer: tuple[str, int]) -> None:
            seen.append(peer)

        def getsockname(self) -> tuple[str, int]:
            return ("192.0.2.7", 40000)

        def close(self) -> None:
            seen.append("closed")

    monkeypatch.setattr(as_team.socket, "socket", Probe)
    assert as_team.lan_address() == "192.0.2.7"
    assert seen == [as_team.socket.SOCK_DGRAM, ("192.0.2.1", 9), "closed"]


def test_the_flows_code_is_exchanged_and_the_key_stored(tmp_path: Path):
    answer = {"id": 99, "slug": "dreamference-engine", "pem": "PEM"}
    client, session = github({("POST", "/app-manifests/abc/conversions"): (201, answer)})
    stored = as_team.ManifestRegistration(client, as_team.TeamRegistry()).convert(
        "engine", "abc", tmp_path / "k"
    )
    assert stored.app_id == 99
    assert session.calls[0]["auth"] is None
    assert (tmp_path / "k" / "engine.pem").read_text(encoding="utf-8") == "PEM"


def test_the_command_line_prints_owners_and_refuses_with_status_one(
    keys: Path, capsys: pytest.CaptureFixture[str], tmp_path: Path
):
    client, _session = github({})
    assert as_team.main(["owners", "ragon-rs/src/night.rs"], github=client) == 0
    assert capsys.readouterr().out == "ragon-rs/src/night.rs: night-shift\n"
    message = tmp_path / "message.txt"
    message.write_text(f"About {FORBIDDEN}\n", encoding="utf-8")
    assert as_team.main(["check-message", str(message)], github=client) == 1
    assert "reword" in capsys.readouterr().err
    assert as_team.main(["whoami", "marketing"], github=client) == 1


def test_no_token_or_key_material_is_ever_printed(keys: Path, capsys: pytest.CaptureFixture[str]):
    client, _session = github(token_routes())
    assert as_team.main(["status"], github=client) == 0
    output = capsys.readouterr().out
    assert "not a real key" not in output
    assert output.count("✅") == 15
    assert os.environ["DREAMFERENCE_TEAM_BOTS_DIR"] == str(keys)


# Publishing hours and the queue.

AT_NINE = datetime(2020, 10, 20, 9, 7, tzinfo=UTC)
AT_NOON = datetime(2020, 10, 20, 12, 0, tzinfo=UTC)


def test_the_shipped_registry_publishes_immediately():
    assert as_team.TeamRegistry().publish_immediately is True


def test_a_write_outside_any_hours_goes_through(keys: Path, capsys: pytest.CaptureFixture[str]):
    client, _session = github({})
    run = as_team.Run(
        as_team.parser().parse_args(["gate", "5"]),
        as_team.TeamRegistry(),
        client,
        as_team.MessageGuard(),
        as_team.Git(keys),
        lambda: AT_NOON,
    )
    run.writes()
    assert run.in_hours()
    as_team.parser().parse_args(["--now", "gate", "5"])


def test_a_held_publish_is_pinned_to_commits_and_runs_at_the_hour(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "commit", "-q", "-am", "Change a")
    head = git(repo, "rev-parse", "HEAD")
    body = repo / "body.md"
    body.write_text("Why.", encoding="utf-8")
    client, _session = github(
        {
            **token_routes(),
            ("GET", f"/repos/{REPO}/git/ref/heads/work"): (404, {"message": "Not Found"}),
            ("GET", f"/repos/{REPO}/git/commits/{base}"): (200, {"tree": {"sha": "t"}}),
        }
    )
    held = ["publish", "agent", "--branch", "work", "--base", "HEAD~1"]
    assert as_team.main(["queue", *held], github=client, cwd=repo, clock=lambda: AT_NOON) == 0
    pr = ["pr", "agent", "--branch", "work", "--title", "Change a", "--body-file", str(body)]
    assert as_team.main(["queue", *pr], github=client, cwd=repo, clock=lambda: AT_NOON) == 0
    body.write_text("changed after queueing", encoding="utf-8")
    (repo / "a.txt").write_text("three\n", encoding="utf-8")
    git(repo, "commit", "-q", "-am", "Later work")
    ran: list[tuple[str, Any]] = []
    monkeypatch.setitem(as_team.COMMANDS, "publish", lambda run: ran.append(("publish", run.args)))
    monkeypatch.setitem(as_team.COMMANDS, "pr", lambda run: ran.append(("pr", run.body())))
    assert as_team.main(["flush"], github=client, cwd=repo, clock=lambda: AT_NOON) == 0
    (first, publish_args), second = ran
    assert first == "publish"
    assert (publish_args.base, publish_args.head, publish_args.now) == (base, head, True)
    assert second == ("pr", "Why.")
    assert as_team.PublishQueue().entries() == []


def test_holding_a_new_branch_refuses_a_base_github_lacks(keys: Path, repo: Path):
    base = git(repo, "rev-parse", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "commit", "-q", "-am", "Change a")
    client, _session = github(
        {
            **token_routes(),
            ("GET", f"/repos/{REPO}/git/ref/heads/work"): (404, {"message": "Not Found"}),
            ("GET", f"/repos/{REPO}/git/commits/{base}"): (
                422,
                {"message": "Object does not exist"},
            ),
        }
    )
    held = ["queue", "publish", "agent", "--branch", "work", "--base", "HEAD~1"]
    assert as_team.main(held, github=client, cwd=repo, clock=lambda: AT_NOON) == 1
    assert as_team.PublishQueue().entries() == []


def test_a_held_publish_of_an_executable_file_takes_the_git_route(keys: Path, repo: Path):
    script = repo / "run.sh"
    script.write_text("echo hi\n", encoding="utf-8")
    script.chmod(0o755)
    git(repo, "add", "run.sh")
    git(repo, "update-index", "--chmod=+x", "run.sh")
    git(repo, "commit", "-q", "-m", "Add a script")
    base = git(repo, "rev-parse", "HEAD~1")
    client, _session = github(
        {
            **token_routes(),
            ("GET", f"/repos/{REPO}/git/ref/heads/work"): (404, {"message": "Not Found"}),
            ("GET", f"/repos/{REPO}/git/commits/{base}"): (
                200,
                {"sha": base, "tree": {"sha": git(repo, "rev-parse", "HEAD~1^{tree}")}},
            ),
        }
    )
    held = ["queue", "publish", "agent", "--branch", "work", "--base", "HEAD~1"]
    assert as_team.main(held, github=client, cwd=repo, clock=lambda: AT_NOON) == 0
    (entry,) = as_team.PublishQueue().entries()
    assert json.loads(entry.read_text(encoding="utf-8"))["argv"][-2:] == ["--via", "git"]


def test_a_held_command_records_the_clone_not_a_linked_worktree(keys: Path, repo: Path):
    worktree = repo.parent / "linked"
    git(repo, "worktree", "add", "-q", str(worktree), "-b", "side")
    client, _session = github({})
    argv = ["queue", "gate", "5"]
    assert as_team.main(argv, github=client, cwd=worktree, clock=lambda: AT_NOON) == 0
    (entry,) = as_team.PublishQueue().entries()
    assert json.loads(entry.read_text(encoding="utf-8"))["cwd"] == str(repo.resolve())


def test_a_failing_held_command_stops_the_flush_and_stays_held(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
):
    client, _session = github({})
    for number in ("5", "6"):
        assert (
            as_team.main(["queue", "gate", number], github=client, cwd=repo, clock=lambda: AT_NOON)
            == 0
        )

    def refuse(run: Any) -> None:
        raise as_team.Refusal("GitHub answered 502")

    monkeypatch.setitem(as_team.COMMANDS, "gate", refuse)
    assert as_team.main(["flush"], github=client, cwd=repo, clock=lambda: AT_NINE) == 1
    err = capsys.readouterr().err
    assert "stopped the flush" in err and "gate 5" in err and "502" in err
    assert len(as_team.PublishQueue().entries()) == 2


def test_flush_runs_entries_in_order_and_stops_at_the_first_failure(
    keys: Path, repo: Path, monkeypatch: pytest.MonkeyPatch
):
    client, _session = github({})
    for number in ("5", "6", "7"):
        assert as_team.main(["queue", "gate", number], github=client, cwd=repo) == 0
    seen: list[str] = []

    def gate(run: Any) -> None:
        seen.append(str(run.args.number))
        if str(run.args.number) == "6":
            raise as_team.Refusal("boom")

    monkeypatch.setitem(as_team.COMMANDS, "gate", gate)
    assert as_team.main(["flush"], github=client, cwd=repo, clock=lambda: AT_NOON) == 1
    assert seen == ["5", "6"]
    assert len(as_team.PublishQueue().entries()) == 2


def test_only_writes_are_held(keys: Path, repo: Path, capsys: pytest.CaptureFixture[str]):
    client, _session = github({})
    assert as_team.main(["queue", "status"], github=client, cwd=repo) == 1
    assert "only publish, pr, review, gate, merge" in capsys.readouterr().err


def test_the_timer_runs_flush_every_ten_minutes(keys: Path, capsys: pytest.CaptureFixture[str]):
    assert as_team.main(["timer"], github=github({})[0]) == 0
    units = capsys.readouterr().out
    assert "OnCalendar=*-*-* *:00/10:00 UTC" in units
    assert "Persistent=true" in units
    assert "as_team.py flush" in units
    assert "Environment=TZ=UTC" in units


def test_flush_runs_the_refresh_step_first_at_any_hour(
    keys: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    client, _session = github({**token_routes()})
    steps: list[str] = []
    refresh = lambda: steps.append("refresh")  # noqa: E731
    assert (
        as_team.main(["flush"], github=client, cwd=repo, clock=lambda: AT_NOON, refresh=refresh)
        == 0
    )
    assert steps == ["refresh"]
    steps.clear()
    assert (
        as_team.main(["flush"], github=client, cwd=repo, clock=lambda: AT_NINE, refresh=refresh)
        == 0
    )
    assert steps == ["refresh"]
    assert as_team.main(["queue"], github=client, cwd=repo, clock=lambda: AT_NOON) == 0
    assert "rbrb refresh" in capsys.readouterr().out


DOCS_BOT = "dreamference-docs[bot]"
DOCS_BOT_EMAIL = f"42+{DOCS_BOT}@users.noreply.github.com"
RBRB_REFRESH_AT = datetime(2026, 12, 19, 21, 30, tzinfo=UTC)


def _committing(name: str = DOCS_BOT, email: str = DOCS_BOT_EMAIL, times: int = 1) -> str:
    """A stand-in refresh script: commits in the data checkout it is given, as the real one would."""
    return (
        "import os, subprocess, sys\n"
        "data = sys.argv[sys.argv.index('--data-dir') + 1]\n"
        f"date = {RBRB_REFRESH_AT.isoformat()!r}\n"
        "env = dict(os.environ, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)\n"
        f"for n in range({times}):\n"
        "    with open(data + '/point.txt', 'a', encoding='utf-8') as f: f.write('x')\n"
        "    subprocess.run(['git', '-C', data, 'add', 'point.txt'], check=True)\n"
        f"    subprocess.run(['git', '-C', data, '-c', 'user.name={name}', '-c', 'user.email={email}',"
        " 'commit', '-q', '-m', 'docs: RBRB 2026-W51 so far'], check=True, env=env)\n"
    )


class RbrbSetting:
    """This repository with a bare origin, a bare RBRB repository, and where its data checkout goes."""

    def __init__(self, tmp_path: Path, repo: Path, script: str) -> None:
        self.repo = repo
        self.origin = tmp_path / "origin.git"
        self.rbrb = tmp_path / "rbrb.git"
        self.data = tmp_path / "cache" / "rbrb-data"
        (repo / "scripts").mkdir()
        (repo / "scripts" / "rbrb_refresh.py").write_text(script, encoding="utf-8")
        git(repo, "add", "scripts")
        git(repo, "commit", "-q", "-m", "script")
        git(tmp_path, "init", "-q", "--bare", "-b", "main", str(self.origin))
        git(repo, "remote", "add", "origin", str(self.origin))
        git(repo, "push", "-q", "origin", "main")
        git(tmp_path, "init", "-q", "--bare", "-b", "main", str(self.rbrb))
        self.add_data("first data", "2026-01-01T00:00:00+0000")
        self.published = git(self.origin, "rev-parse", "main")

    def add_data(self, message: str, date: str) -> None:
        """Publish one commit in the RBRB repository, as another machine would."""
        other = self.rbrb.parent / f"other-{len(list(self.rbrb.parent.iterdir()))}"
        git(self.rbrb.parent, "clone", "-q", str(self.rbrb), str(other))
        git(other, "checkout", "-q", "-B", "main")
        env = dict(os.environ, GIT_AUTHOR_DATE=date, GIT_COMMITTER_DATE=date)
        who = ["-c", "user.name=someone", "-c", "user.email=someone@example.com"]
        subprocess.run(
            ["git", *who, "commit", "-q", "--allow-empty", "-m", message],
            cwd=other,
            check=True,
            env=env,
        )
        git(other, "push", "-q", "origin", "main")

    def refresh(self, hour: int = 21, minute: int = 30) -> None:
        """One flush's refresh step on the fixture's UTC day."""
        at = RBRB_REFRESH_AT.replace(hour=hour, minute=minute)
        as_team.refresh_rbrb(self.repo, self.data, str(self.rbrb), now=lambda: at)

    def commits(self) -> int:
        return int(git(self.rbrb, "rev-list", "--count", "main"))

    def assert_main_tree_untouched(self) -> None:
        assert git(self.origin, "rev-parse", "main") == self.published
        assert git(self.origin, "for-each-ref", "--format=%(refname)") == "refs/heads/main"
        assert git(self.repo, "rev-parse", "HEAD") == self.published
        assert len(git(self.repo, "worktree", "list").splitlines()) == 1


def test_refresh_rbrb_pushes_to_the_rbrb_repository_and_leaves_this_one_alone(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    # The checkout the flush runs from may be old or dirty: the scripts of origin/main run, not its own.
    (repo / "scripts" / "rbrb_refresh.py").write_text("raise SystemExit(1)\n", encoding="utf-8")
    setting.refresh()
    assert "pushed to dreamference/rbrb" in capsys.readouterr().out
    assert git(setting.rbrb, "log", "-1", "--format=%s", "main") == "docs: RBRB 2026-W51 so far"
    assert git(repo, "status", "--porcelain") == "M scripts/rbrb_refresh.py"  # left as it was
    setting.assert_main_tree_untouched()


def test_a_whole_day_of_flushes_makes_one_data_commit_and_none_in_the_main_tree(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    for hour in range(24):
        setting.refresh(hour, 0)
        assert setting.commits() == (1 if hour < 21 else 2)
    lines = capsys.readouterr().out.splitlines()
    assert len(lines) == 24
    assert sum("pushed" in line for line in lines) == 1
    assert sum("skipped" in line for line in lines) == 23
    setting.assert_main_tree_untouched()


def test_a_closed_week_s_commit_is_the_day_s_commit_too(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    setting.add_data("docs: RBRB for 2026-W50", RBRB_REFRESH_AT.isoformat())
    setting.refresh()
    assert "skipped" in capsys.readouterr().out
    assert setting.commits() == 2


def test_rbrb_refresh_is_due_reads_the_day_s_commit_from_origin_main() -> None:
    calls: list[tuple[str, ...]] = []

    def stand_in(out: str, code: int = 0) -> Any:
        def run(*args: str) -> subprocess.CompletedProcess[str]:
            calls.append(args)
            return subprocess.CompletedProcess(args, code, out, "")

        return run

    evening = datetime(2026, 12, 19, 21, 0, tzinfo=UTC)
    assert as_team.rbrb_refresh_is_due(stand_in(""), evening)
    assert calls[-1][:3] == ("log", "origin/main", "--since=2026-12-19T00:00:00+00:00")
    assert not as_team.rbrb_refresh_is_due(stand_in("docs: RBRB 2026-W51 so far\n"), evening)
    assert not as_team.rbrb_refresh_is_due(stand_in("", 128), evening)  # no answer: no write
    calls.clear()
    assert not as_team.rbrb_refresh_is_due(stand_in(""), evening.replace(hour=20, minute=59))
    assert calls == []  # before the hour, git is not even asked


@pytest.mark.parametrize(
    ("script", "reason"),
    [
        (_committing("someone", "someone@example.com"), "not by a team bot"),
        (_committing(email="someone@example.com"), "not by a team bot"),
        (_committing("dreamference-nobody[bot]"), "not by a team bot"),
        (_committing(times=2), "expected exactly one new commit"),
    ],
)
def test_refresh_rbrb_pushes_only_one_commit_made_by_a_team_bot(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str], script: str, reason: str
) -> None:
    setting = RbrbSetting(tmp_path, repo, script)
    setting.refresh()
    out = capsys.readouterr().out
    assert reason in out and "not pushed" in out
    assert setting.commits() == 1


def test_the_commit_command_makes_a_commit_the_rbrb_push_accepts(keys: Path, repo: Path) -> None:
    """The real `commit docs`, which rbrb_refresh.py calls, under a checkout configured for somebody else."""
    client, _session = github(
        {**token_routes(), ("GET", "/users/dreamference-docs%5Bbot%5D"): (200, {"id": 42})}
    )
    git(repo, "update-ref", "refs/remotes/origin/main", "HEAD")
    (repo / "a.txt").write_text("two\n", encoding="utf-8")
    git(repo, "add", "a.txt")
    argv = ["commit", "docs", "-m", "docs: RBRB 2026-W51 so far", "--ragon-tokens", "0"]
    assert as_team.main(argv, github=client, cwd=repo) == 0
    assert git(repo, "log", "-1", "--format=%an|%ae|%cn|%ce") == "|".join(
        [DOCS_BOT, DOCS_BOT_EMAIL] * 2
    )

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(["git", *args], cwd=repo, capture_output=True, text=True)

    assert as_team.rbrb_commit_problem(run) is None


def test_refresh_rbrb_says_in_one_line_that_the_repository_is_missing(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    setting.rbrb.rename(tmp_path / "gone.git")
    setting.refresh()
    assert capsys.readouterr().out == (
        "rbrb refresh: failed (dreamference/rbrb is missing or cannot be read; nothing written)\n"
    )
    setting.assert_main_tree_untouched()


@pytest.mark.parametrize("pushurl", [False, True])
def test_refresh_rbrb_refuses_a_data_checkout_of_another_repository(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str], pushurl: bool
) -> None:
    """RBRB_DATA_DIR on a checkout of this repository would be reset and pushed to its main."""
    setting = RbrbSetting(tmp_path, repo, _committing())
    if pushurl:
        git(tmp_path, "clone", "-q", str(setting.rbrb), str(setting.data))
        git(setting.data, "config", "remote.origin.pushurl", str(setting.origin))
    else:
        git(tmp_path, "clone", "-q", str(setting.origin), str(setting.data))
    (setting.data / "work.txt").write_text("unsaved\n", encoding="utf-8")
    setting.refresh()
    assert "not a clone of dreamference/rbrb" in capsys.readouterr().out
    assert (setting.data / "work.txt").exists()
    assert setting.commits() == 1
    setting.assert_main_tree_untouched()


def test_refresh_rbrb_clones_the_data_checkout_with_this_repository_s_pre_push_hook(
    tmp_path: Path, repo: Path
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    hook = repo / ".git" / "hooks" / "pre-push"
    hook.parent.mkdir(exist_ok=True)
    hook.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    setting.refresh(hour=9)
    copied = setting.data / ".git" / "hooks" / "pre-push"
    assert copied.read_text(encoding="utf-8") == hook.read_text(encoding="utf-8")


def test_refresh_rbrb_prints_one_line_when_the_push_is_refused(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, _committing())
    hook = setting.rbrb / "hooks" / "pre-receive"
    hook.parent.mkdir(exist_ok=True)
    hook.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    hook.chmod(0o755)
    setting.refresh()
    assert "push to dreamference/rbrb refused" in capsys.readouterr().out
    assert setting.commits() == 1
    setting.assert_main_tree_untouched()
    hook.unlink()  # the next flush starts over from the published data and gets its one commit through
    setting.refresh()
    assert "pushed" in capsys.readouterr().out
    assert setting.commits() == 2


def test_refresh_rbrb_passes_on_why_the_script_failed(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, "raise SystemExit('no data')\n")
    setting.refresh()
    assert capsys.readouterr().out == "rbrb refresh: failed (no data)\n"
    setting.assert_main_tree_untouched()


def test_refresh_rbrb_data_checkout_defaults_to_the_cache(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.delenv("RBRB_DATA_DIR", raising=False)
    assert as_team.rbrb_data_dir() == Path.home() / ".cache" / "rbrb-data"
    monkeypatch.setenv("RBRB_DATA_DIR", "/elsewhere/rbrb")
    assert as_team.rbrb_data_dir() == Path("/elsewhere/rbrb")


def test_refresh_rbrb_resolves_a_relative_data_directory(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    setting = RbrbSetting(tmp_path, repo, "raise SystemExit('no data')\n")
    monkeypatch.chdir(tmp_path)
    as_team.refresh_rbrb(repo, Path("rel/rbrb-data"), str(setting.rbrb))
    assert capsys.readouterr().out.startswith("rbrb refresh: ")
    assert (tmp_path / "rel" / "rbrb-data" / ".git").exists()
    assert not (tmp_path / "rel" / "rel").exists()


def test_refresh_rbrb_prints_one_line_when_the_data_parent_is_unwritable(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    setting = RbrbSetting(tmp_path, repo, "raise SystemExit('no data')\n")
    blocker = tmp_path / "blocker"
    blocker.write_text("a file, not a directory", encoding="utf-8")
    as_team.refresh_rbrb(repo, blocker / "rbrb-data", str(setting.rbrb))
    out = capsys.readouterr().out
    assert out.startswith("rbrb refresh: failed (") and out.count("\n") == 1


def test_refresh_rbrb_prints_one_line_when_a_git_command_hangs(
    tmp_path: Path, repo: Path, capsys: pytest.CaptureFixture[str], monkeypatch: pytest.MonkeyPatch
) -> None:
    setting = RbrbSetting(tmp_path, repo, "raise SystemExit('no data')\n")
    seen: list[Any] = []

    def hung(argv: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        seen.append(kwargs.get("timeout"))
        raise subprocess.TimeoutExpired(argv, kwargs.get("timeout") or 0)

    monkeypatch.setattr(as_team.subprocess, "run", hung)
    as_team.refresh_rbrb(repo, tmp_path / "cache" / "rbrb-data", str(setting.rbrb))
    out = capsys.readouterr().out
    assert out.startswith("rbrb refresh: failed (") and out.count("\n") == 1
    assert seen and all(seen)


def test_the_contributor_check_exempts_every_team_bot_by_name():
    workflow = (ROOT / ".github" / "workflows" / "cla.yml").read_text()
    [allowlist] = re.findall(r"^ +allowlist: (\S+)$", workflow, re.MULTILINE)
    names = allowlist.split(",")
    # Anyone may register an App whose name fits a pattern, so every exempt account is spelt out.
    assert not [name for name in names if "*" in name]
    bots = {as_team.bot_login(team) for team in as_team.TeamRegistry().teams}
    assert bots - set(names) == set()
