"""Settings > Personalization > Memory in a real browser, against the candidate's real `ragon web serve`.

Fake-tests audit row 72. The page's switches go through the shipped bridge and policy to the real
`ragon app-server` (`config/value/write`); a disposable CODEX_HOME holds the config. The browser
toggles the switches and reloads the page; the outcome is then read from `config.toml` on disk (the
exact key paths), not from the page.

Gated: RAGON_E2E_RAGON is the candidate `ragon` binary, RAGON_E2E_PLAYWRIGHT_DIR a directory whose
node_modules holds playwright (and a downloaded chromium); RAGON_E2E_REQUIRE=1 turns a missing gate
into a failure so the release-check job cannot go green without running it.
"""

import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

import pytest

from dreamference.accounts import AccountsJwt, AccountsOauth, AccountsService, AccountsStore

USER, PASSWORD = "alice", "settings-password-long-enough"
STUB_MODEL = Path(__file__).resolve().parent.parent / ".github" / "scripts" / "stub_model_server.py"
DRIVER = Path(__file__).with_name("settings_page_driver.js")
RAGON = os.environ.get("RAGON_E2E_RAGON", "")
PLAYWRIGHT_DIR = os.environ.get("RAGON_E2E_PLAYWRIGHT_DIR", "")
REQUIRED = os.environ.get("RAGON_E2E_REQUIRE") == "1"
NODE = shutil.which("node")
GATE = bool(
    RAGON
    and PLAYWRIGHT_DIR
    and NODE
    and Path(PLAYWRIGHT_DIR, "node_modules", "playwright").is_dir()
)

pytestmark = [
    pytest.mark.installed_binary,
    pytest.mark.skipif(
        not GATE and not REQUIRED, reason="needs RAGON_E2E_RAGON, RAGON_E2E_PLAYWRIGHT_DIR and node"
    ),
]


# The launcher puts `-c memories.*=true` on the app-server for every key `config.toml` does not set
# (ragon-rs/src/memories.rs), so a key the user's file already holds is the one a Settings write wins.
SEEDED = "[features]\nmemories = true\n[memories]\nuse_memories = true\ngenerate_memories = true\n"


class SettingsSocketPathError(Exception):
    """The long test directory prevented the Settings fixture from opening its socket."""


class KnownSessionOverrideError(Exception):
    """The one expected failure: the switch snaps back because the launcher's session flag wins."""


# fresh-config is a known product bug (row 72): the write lands in config.toml but the app-server
# reports "Overridden by session flags", so the switch snaps back. strict xfail: it turns the release
# check red the day the bug is fixed, as a prompt to drop the marker.
FRESH = pytest.param(
    "",
    False,
    id="fresh-config",
    marks=pytest.mark.xfail(
        strict=True,
        raises=KnownSessionOverrideError,
        reason="launcher session flags override the Settings write on a config without the keys",
    ),
)


def _accounts(tmp_path: Path, codex_home: Path):
    """A real accounts service holding the one account the node serves; the browser signs in as it."""
    store = AccountsStore(tmp_path / "accounts.db", primary_name="box", audit_sink=lambda _l: None)
    signer = AccountsJwt(tmp_path / "key.pem", AccountsService.issuer("box"), "node-1", "box")
    store.create_user(USER, PASSWORD)
    service = AccountsService.server(AccountsOauth(store, signer, log=lambda _l: None), port=0)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    served = codex_home / "web"
    served.mkdir()
    (served / "served-account.json").write_text(
        json.dumps({"user_id": store.user_by_name(USER)["user_id"], "username": USER})
    )
    return service


def _wait_http(url: str, seconds: int) -> None:
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            urllib.request.urlopen(url, timeout=2)
            return
        except urllib.error.HTTPError:
            return
        except OSError:
            time.sleep(0.3)


def _stop(web: subprocess.Popen) -> None:
    """Ends the launcher and everything it started, in bounded time, never raising over the test's own failure."""
    for sig, wait in ((signal.SIGTERM, 10), (signal.SIGKILL, 10)):
        try:
            os.killpg(web.pid, sig)
        except ProcessLookupError:
            break
        try:
            web.wait(timeout=wait)
            break
        except subprocess.TimeoutExpired:
            continue


@pytest.mark.parametrize(
    ("seed", "long_tmp"),
    [
        pytest.param(SEEDED, False, id="config-holds-the-keys"),
        FRESH,
        pytest.param(
            SEEDED,
            True,
            id="long-pytest-path",
            marks=pytest.mark.xfail(
                os.name == "posix", strict=True, raises=SettingsSocketPathError, reason="bug #5127"
            ),
        ),
    ],
)
def test_settings_switches_reach_config_toml_and_survive_a_reload(claim, tmp_path, seed, long_tmp):
    assert GATE, (
        "RAGON_E2E_REQUIRE=1 but RAGON_E2E_RAGON / RAGON_E2E_PLAYWRIGHT_DIR / node are not usable"
    )
    if long_tmp:
        tmp_path /= "nested-runner-directory-for-settings-browser-tests-with-a-long-path"
        tmp_path.mkdir()
    home = tmp_path / "home"
    codex_home = tmp_path / "codex-home"
    home.mkdir()
    codex_home.mkdir()
    if seed:
        (codex_home / "config.toml").write_text(seed)
    # The app-server waits for a model server's /v1/models before it serves the UI; an isolated home
    # on a runner has none, so a loopback stand-in answers it (as the Windows egress audit does).
    model_port = claim()
    model = subprocess.Popen(
        [sys.executable, str(STUB_MODEL), str(model_port)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    accounts = _accounts(tmp_path, codex_home)
    accounts_port = str(accounts.server_address[1])
    env = dict(
        os.environ,
        RAGON_ACCOUNTS_URL=f"http://127.0.0.1:{accounts_port}",
        HOME=str(home),
        CODEX_HOME=str(codex_home),
        DREAMFERENCE_VLLM_HOST=f"http://127.0.0.1:{model_port}",
    )
    port = claim()
    _wait_http(f"http://127.0.0.1:{model_port}/v1/models", 30)
    web_log = tmp_path / "web.stderr"
    with web_log.open("wb") as stderr:
        web = subprocess.Popen(
            [RAGON, "web", "serve", "--port", str(port), "--accounts-port", accounts_port],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=stderr,
            start_new_session=True,
        )
    try:
        base = f"http://127.0.0.1:{port}"
        _wait_http(base + "/login", 30)
        opened = subprocess.run(
            [RAGON, "web", "open", "--print-url"],
            env=env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        login_url = opened.stdout.strip().splitlines()[-1]
        run = subprocess.run(
            [NODE, str(DRIVER), login_url],
            env=dict(
                env,
                RAGON_E2E_PLAYWRIGHT_DIR=PLAYWRIGHT_DIR,
                RAGON_E2E_USER=USER,
                RAGON_E2E_PASSWORD=PASSWORD,
            ),
            capture_output=True,
            text=True,
            timeout=180,
        )
        if (
            run.returncode != 0
            and not seed
            and "memories.generate_memories did not become false" in run.stderr
        ):
            # The known bug only when the real app-server answered this key's own write with okOverridden
            # (the driver pairs answer and request by id; the UI itself shows nothing) AND the write
            # reached disk; a missing write or any other outcome is a real failure.
            written = tomllib.loads((codex_home / "config.toml").read_text())
            reached_disk = written.get("memories", {}).get("generate_memories") is False
            if "app-server answered this key's write: okOverridden" in run.stderr and reached_disk:
                raise KnownSessionOverrideError(run.stderr[-600:])
        if run.returncode != 0 and long_tmp and 'button[aria-label="Account"]' in run.stderr:
            server_error = web_log.read_text(errors="replace")
            if "path must be shorter than SUN_LEN" in server_error:
                raise SettingsSocketPathError(
                    "Account button timed out after the Unix socket path exceeded SUN_LEN"
                )
        assert run.returncode == 0, run.stderr[-2000:]
        seen = json.loads(run.stdout.strip().splitlines()[-1])
        config = tomllib.loads((codex_home / "config.toml").read_text())
    finally:
        _stop(web)
        _stop(model)
        accounts.shutdown()
    # The page started from the defaults (both on) and, after a full reload, shows what it wrote.
    assert seen["initial"] == {"memories": True, "generate": True}
    assert seen["afterReloadGenerate"] is False
    assert seen["afterReloadMemories"] is False
    assert seen["dependentsDisabled"] is True
    # The values landed under the exact keys, in the disposable CODEX_HOME's config.toml.
    assert config["features"]["memories"] is False
    assert config["memories"]["generate_memories"] is False
    # Nothing else moved, judged against what was seeded: a key the file held keeps its value, a key it
    # did not hold is not invented, and no stray key appeared.
    expected_use = True if "use_memories" in seed else None
    assert config["memories"].get("use_memories") == expected_use, config["memories"]
    stray = [k for k in config["memories"] if k not in {"generate_memories", "use_memories"}]
    assert not stray, f"unexpected keys written under [memories]: {stray}"
