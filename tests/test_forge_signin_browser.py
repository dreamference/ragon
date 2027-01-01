"""Forgejo's "sign in with Ragon" in a real browser, against a real Forgejo (AUTH §14.2).

Tracker #846. A member of the node opens the forge's sign-in page under `ragon web`'s `/forge/`,
presses Ragon, allows it on the authorize page and lands on their own Forgejo dashboard, which a
reload keeps. Real: Forgejo (the pinned image, a throwaway container), its OAuth source as
`ragon-admin` adds it, the accounts service, `ragon web serve` and Chromium. The container reaches
the accounts service on its own network's gateway, over plain HTTP; the release gate's E9b
(desktop/electron/e2e/gate-forge.e2e.ts) covers the node's certificate.
"""

import base64
import json
import os
import re
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts.accounts_jwt import AccountsJwt
from dreamference.accounts.accounts_oauth import AccountsOauth
from dreamference.accounts.accounts_parallel_server import AccountsParallelServer
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.forge import ForgeAccounts, ForgeAppIni, ForgeContainer, ForgeSettings
from dreamference.forge.forge_oauth_client import ForgeOauthClient
from tests.test_accounts_page_browser import GATE, NODE, PASSWORD, PLAYWRIGHT_DIR, RAGON
from tests.test_forge_private import throwaway_forge  # noqa: F401 - the real Forgejo

DRIVER = Path(__file__).with_name("forge_signin_driver.js")
MEMBER = "alice"
PRIMARY = "box"

pytestmark = [pytest.mark.forge_container, pytest.mark.installed_binary]


def _wait(url: str) -> None:
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        try:
            urllib.request.urlopen(url, timeout=2)
            return
        except urllib.error.HTTPError:
            return
        except OSError:
            time.sleep(0.3)
    raise AssertionError(f"{url} did not answer")


@pytest.fixture
def forge_node(claim, request, tmp_path, monkeypatch):
    """A node whose web server mounts the throwaway Forgejo, with Ragon as its sign-in source."""
    web_port = claim()
    base = f"http://127.0.0.1:{web_port}"
    render = ForgeAppIni.render
    monkeypatch.setattr(
        ForgeAppIni,
        "render",
        classmethod(
            lambda cls, *args: re.sub(
                r"(?m)^ROOT_URL = .*$", f"ROOT_URL = {base}/forge/", render(*args)
            )
        ),
    )
    request.getfixturevalue("throwaway_forge")
    if not GATE:
        pytest.fail(
            "the container ran, but RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR or node is missing"
        )

    # One accounts service on two addresses: the node's own, and the one the container reaches.
    found = ForgeContainer.docker(
        ["network", "inspect", "-f", "{{(index .IPAM.Config 0).Gateway}}", ForgeContainer.network]
    )
    gateway = found.stdout.strip()
    issuer = f"http://{gateway}:{claim()}"
    store = AccountsStore(
        tmp_path / "accounts.db", primary_name=PRIMARY, audit_sink=lambda _l: None
    )
    store.create_user("owner-of-the-node", PASSWORD)  # the first account is the admin
    member = store.create_user(MEMBER, PASSWORD)
    signer = AccountsJwt(tmp_path / "key.pem", issuer, "node-1", PRIMARY)
    oauth = AccountsOauth(store, signer, log=lambda _l: None)
    oauth.web_root = base
    handler = AccountsService.handler_class(oauth)
    outside = AccountsParallelServer((gateway, int(issuer.rsplit(":", 1)[1])), handler)
    inside = AccountsParallelServer(("127.0.0.1", 0), handler)
    for service in (outside, inside):
        threading.Thread(target=service.serve_forever, daemon=True).start()
    record, _ = ForgeOauthClient.register("node-1", f"{base}/forge")
    store.put_forgejo_client("node-1", record)
    refused = ForgeOauthClient.ensure_source(issuer)
    assert refused is None, refused

    home = tmp_path / "home"
    (home / ".ragon" / "web").mkdir(parents=True)
    (home / ".ragon" / "web" / "served-account.json").write_text(
        json.dumps({"user_id": store.user_by_name(MEMBER)["user_id"], "username": MEMBER})
    )
    # Where this node's forge answers, as its supervisor reports it; without it the web server would
    # use port 3200, the forge of the machine the test runs on.
    state = tmp_path / "node-dir" / "node" / "sidecars-state.json"
    state.parent.mkdir(parents=True)
    state.write_text(
        json.dumps([{"id": "forge", "port": ForgeContainer.http_port, "state": "running"}])
    )
    # The owner's password is there too: a member must get their own account, never the owner's.
    secrets = tmp_path / "node-dir" / "forge" / "secrets"
    secrets.mkdir(parents=True)
    (secrets / "owner-password").write_text(ForgeSettings.read_secret("owner-password"))
    with tempfile.TemporaryDirectory(prefix="rg-") as runtime:
        env = dict(
            os.environ,
            HOME=str(home),
            XDG_RUNTIME_DIR=runtime,
            RAGON_NODE_DIR=str(tmp_path / "node-dir"),
            RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{inside.server_address[1]}",
        )
        argv = [RAGON, "web", "serve", "--port", str(web_port)]
        argv += ["--accounts-port", str(inside.server_address[1])]
        with (tmp_path / "web.log").open("w") as log:
            web = subprocess.Popen(argv, env=env, stdout=log, stderr=log)
        try:
            _wait(f"{base}/signin")
            yield {"base": base, "member": member}
        finally:
            web.terminate()
            web.wait(timeout=20)
            for service in (outside, inside):
                service.shutdown()


def _sign_in_to_forge(forge_node) -> None:
    token = ForgeAccounts.admin_token()
    assert ForgeContainer.api("GET", f"/users/{MEMBER}", token)[0] == 404
    env = dict(
        os.environ,
        BASE=forge_node["base"],
        USER=MEMBER,
        PASSWORD=PASSWORD,
        NODE_PATH=str(Path(PLAYWRIGHT_DIR) / "node_modules"),
    )
    done = subprocess.run([NODE, str(DRIVER)], env=env, capture_output=True, text=True, timeout=240)
    assert done.returncode == 0, done.stderr[-1500:]
    seen = json.loads(done.stdout.strip().splitlines()[-1])
    assert "error" not in seen, json.dumps(seen, indent=1)
    # Nobody gets to the forge without signing in to the node first.
    assert seen["stranger"] == 401
    for page in (seen["landed"], seen["reloaded"]):
        assert page["path"] == "/forge/"
        assert "Dashboard" in page["title"]
        assert page["profile"] == f"/forge/{MEMBER}"
    # Forgejo made the account itself, from what the accounts service told it.
    status, made = ForgeContainer.api("GET", f"/users/{MEMBER}", token)
    assert status == 200 and not made["is_admin"]
    assert made["email"] == ForgeOauthClient.linked_email(MEMBER, PRIMARY)


def test_a_member_signs_in_to_a_real_forgejo_with_their_ragon_account(forge_node) -> None:
    _sign_in_to_forge(forge_node)


def test_a_second_client_clones_and_pushes_through_the_forge_url(forge_node, tmp_path) -> None:
    _sign_in_to_forge(forge_node)
    repo = "second-client"
    status, created = ForgeContainer.api(
        "POST",
        f"/admin/users/{MEMBER}/repos",
        ForgeAccounts.admin_token(),
        {"name": repo, "private": True, "auto_init": True, "default_branch": "main"},
    )
    assert status == 201
    url = created["clone_url"]
    assert url == f"{forge_node['base']}/forge/{MEMBER}/{repo}.git"

    token = ForgeAccounts.generate_token(MEMBER, "git-client-proof", "write:repository")
    assert token is not None
    basic = base64.b64encode(f"{MEMBER}:{token}".encode()).decode("ascii")
    env = dict(
        os.environ,
        GIT_TERMINAL_PROMPT="0",
        GIT_CONFIG_COUNT="2",
        GIT_CONFIG_KEY_0="credential.helper",
        GIT_CONFIG_VALUE_0="",
        GIT_CONFIG_KEY_1=f"http.{url}.extraHeader",
        GIT_CONFIG_VALUE_1=f"Authorization: Basic {basic}",
    )

    client = tmp_path / "second-client"

    def git(*args: str) -> str:
        result = subprocess.run(
            ["git", *args], env=env, capture_output=True, text=True, timeout=30, check=False
        )
        assert result.returncode == 0, (args[0], result.stderr)
        return result.stdout.strip()

    git("clone", "--branch", "main", url, str(client))
    start = git("-C", str(client), "rev-parse", "HEAD")
    (client / "proof.txt").write_text("Pushed from a separate client.\n", encoding="utf-8")
    git("-C", str(client), "add", "proof.txt")
    git(
        "-C",
        str(client),
        "-c",
        "user.name=fixture",
        "-c",
        "user.email=fixture@example.invalid",
        "commit",
        "-m",
        "Record the client proof",
    )
    committed = git("-C", str(client), "rev-parse", "HEAD")
    assert committed != start
    git("-C", str(client), "push", "origin", "HEAD:refs/heads/main")
    assert git("ls-remote", "--refs", url, "refs/heads/main") == f"{committed}\trefs/heads/main"
