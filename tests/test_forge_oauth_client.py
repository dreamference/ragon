"""The node's Forgejo as an OAuth2 client of the primary (specs/DREAMFERENCE_AUTH.md §14.2)."""

import inspect
import json
import socket
import subprocess
import threading
import urllib.error
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.forge import forge_oauth_client as module
from dreamference.forge.forge_app_ini import ForgeAppIni
from dreamference.forge.forge_oauth_client import ForgeOauthClient
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.vllm_server.model_gate_tls import ModelGateTls

ISSUER = "https://primary.local:8443"


def fake_forgejo(calls, listing="", code=0, stderr=""):
    def run(arguments, timeout=300):
        calls.append(list(arguments))
        if arguments[:3] == ["admin", "auth", "list"]:
            return subprocess.CompletedProcess(arguments, 0, stdout=listing, stderr="")
        return subprocess.CompletedProcess(arguments, code, stdout="", stderr=stderr)

    return run


def test_register_keeps_the_secret_once_and_returns_the_record(monkeypatch):
    store = {}
    monkeypatch.setattr(ForgeSettings, "read_secret", classmethod(lambda c, n: store.get(n)))
    monkeypatch.setattr(
        ForgeSettings, "write_secret", classmethod(lambda c, n, v: store.update({n: v}))
    )
    record, secret = ForgeOauthClient.register("n1", "http://box.local:3000/")
    assert record.client_id == "forgejo-n1"
    assert record.allows("http://box.local:3000/user/oauth2/ragon/callback")
    assert secret and store[module.SECRET_SECRET] == secret
    again, none = ForgeOauthClient.register("n1", "http://box.local:3000/")
    assert none is None and again.client_id == record.client_id


def test_ensure_source_adds_then_updates_with_the_discovery_url(monkeypatch):
    store = {module.ID_SECRET: "forgejo-n1", module.SECRET_SECRET: "s3"}
    monkeypatch.setattr(ForgeSettings, "read_secret", classmethod(lambda c, n: store.get(n)))
    calls = []
    monkeypatch.setattr(module.ForgeContainer, "forgejo", staticmethod(fake_forgejo(calls)))
    assert ForgeOauthClient.ensure_source(ISSUER) is None
    add = calls[-1]
    assert add[:3] == ["admin", "auth", "add-oauth"]
    assert add[add.index("--provider") + 1] == "openidConnect"
    assert add[add.index("--auto-discover-url") + 1] == ISSUER + "/.well-known/openid-configuration"
    calls.clear()
    listing = "ID Name Type Enabled\n7   ragon OAuth2 true\n"
    monkeypatch.setattr(
        module.ForgeContainer, "forgejo", staticmethod(fake_forgejo(calls, listing))
    )
    assert ForgeOauthClient.ensure_source(ISSUER) is None
    assert calls[-1][:5] == ["admin", "auth", "update-oauth", "--id", "7"]


def test_ensure_source_without_a_registered_client_does_nothing(monkeypatch):
    monkeypatch.setattr(ForgeSettings, "read_secret", classmethod(lambda c, n: None))
    assert "missing" in ForgeOauthClient.ensure_source(ISSUER)


def test_a_refused_source_says_why_without_the_secret(monkeypatch):
    store = {module.ID_SECRET: "forgejo-n1", module.SECRET_SECRET: "s3cr3t-value"}
    monkeypatch.setattr(ForgeSettings, "read_secret", classmethod(lambda c, n: store.get(n)))
    said = "2026/11/25 ...\nCommand error: Get x509: certificate signed by unknown authority s3cr3t-value\n"
    calls = []
    monkeypatch.setattr(
        module.ForgeContainer, "forgejo", staticmethod(fake_forgejo(calls, code=1, stderr=said))
    )
    problem = ForgeOauthClient.ensure_source(ISSUER)
    assert "unknown authority" in problem and "s3cr3t-value" not in problem


def test_the_email_follows_the_username_and_the_primary_name():
    assert ForgeOauthClient.linked_email("ada", "primary") == "ada@primary.local"


def test_app_ini_links_oauth_accounts_automatically_and_registers_new_ones():
    source = Path(inspect.getsourcefile(ForgeAppIni)).read_text(encoding="utf-8")
    assert '"oauth2_client"' in source
    assert '"ACCOUNT_LINKING": "auto"' in source


def test_forge_oauth_client_source_id_is_none_when_the_listing_fails(monkeypatch):
    monkeypatch.setattr(
        module.ForgeContainer,
        "forgejo",
        staticmethod(
            lambda arguments, timeout=300: subprocess.CompletedProcess(
                list(arguments), 1, stdout="", stderr=""
            )
        ),
    )
    assert ForgeOauthClient.source_id() is None


# -- registration on the primary and the source at start and tick


@pytest.fixture
def kept(monkeypatch):
    """The forge's secrets and state in memory."""
    secrets_ = {}
    state = {}
    monkeypatch.setattr(ForgeSettings, "read_secret", classmethod(lambda c, n: secrets_.get(n)))
    monkeypatch.setattr(
        ForgeSettings, "write_secret", classmethod(lambda c, n, v: secrets_.update({n: v}))
    )
    monkeypatch.setattr(ForgeSettings, "state", classmethod(lambda c: dict(state)))
    monkeypatch.setattr(
        ForgeSettings, "update_state", classmethod(lambda c, **k: state.update(k) or dict(state))
    )
    return SimpleNamespace(secrets=secrets_, state=state)


def test_a_kept_secret_gives_a_record_whose_hash_matches_it(kept):
    first, secret = ForgeOauthClient.register("n1", "http://box.local:3100/forge/")
    again, none = ForgeOauthClient.register("n1", "http://box.local:3100/forge/")
    assert none is None
    assert again.secret_hash == first.secret_hash and again.secret_matches(secret)
    assert again.allows("http://box.local:3100/forge/user/oauth2/ragon/callback")


@pytest.fixture
def primary(monkeypatch, kept):
    """A node whose accounts service answers discovery; records the clients it stores."""
    from dreamference.node.node_settings import NodeSettings

    seen = {"posts": [], "sources": [], "stored": [], "pinned": None, "key": None}
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda c: seen["pinned"]))

    def local_json(cls, path, payload=None, key=None):
        if path == module.DISCOVERY_PATH:
            return {"issuer": ISSUER}
        seen["posts"].append((path, payload, key))
        return {"client_id": "forgejo-n1", "changed": True}

    monkeypatch.setattr(ForgeOauthClient, "local_json", classmethod(local_json))
    monkeypatch.setattr(
        ForgeOauthClient,
        "ensure_source",
        classmethod(lambda c, issuer: seen["sources"].append(issuer)),
    )

    class Store:
        def put_forgejo_client(self, node_id, record):
            seen["stored"].append((node_id, record))
            return True

    from dreamference.accounts import accounts_store

    monkeypatch.setattr(accounts_store, "AccountsStore", Store)
    from dreamference.node.service_key import ServiceKey

    monkeypatch.setattr(ServiceKey, "read", classmethod(lambda c: seen["key"]))
    page = web_server(Forge)
    page.broken = False
    seen["page"] = page
    monkeypatch.setattr(module.ForgeContainer, "http_port", page.server_port)
    yield seen
    page.shutdown()
    page.server_close()


class Quiet(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass


class Forge(Quiet):
    """The forge's Ragon page: 500 without the source, else the way to the primary."""

    def do_GET(self):
        assert self.path == "/user/oauth2/ragon"
        self.send_response(500 if self.server.broken else 307)
        # Never to be followed: it would fail this test's name look-up.
        self.send_header("Location", ISSUER + "/oauth/authorize")
        self.end_headers()


class Discovery(Quiet):
    def do_GET(self):
        self.send_response(200 if self.path == module.DISCOVERY_PATH else 404)
        self.end_headers()


def web_server(handler):
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


def test_the_primary_trusts_the_issuer_first_then_adds_the_source_once(primary, kept):
    lines, changed = ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    # The container must trust the gate's CA before Forgejo can read its discovery document.
    assert changed and "trusts the CA of primary.local" in lines[0]
    assert primary["sources"] == [] and kept.state == {module.STATE_TRUST: ISSUER}
    lines, changed = ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    assert changed and "box" not in lines[0] and "primary.local" in lines[0]
    node_id, record = primary["stored"][-1]
    assert node_id == "n1" and record.client_id == "forgejo-n1"
    assert record.secret_matches(kept.secrets[module.SECRET_SECRET])
    assert primary["sources"] == [ISSUER] and primary["posts"] == []
    assert ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/") == ([], False)
    assert primary["sources"] == [ISSUER] and len(primary["stored"]) == 3


def test_a_secondary_keeps_local_sign_in_in_0_9_9(primary, kept):
    primary["pinned"] = "p-1"
    primary["key"] = "sk-ragon-node"
    assert ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/") == ([], False)
    assert primary["posts"] == [] and primary["sources"] == [] and kept.state == {}


def test_a_secondary_posts_the_hash_with_its_service_key(primary, kept):
    primary["pinned"] = "p-1"
    primary["key"] = "sk-ragon-node"
    record, _ = ForgeOauthClient.register("n1", "http://box.local:3100/forge/")
    assert ForgeOauthClient.put_client("n1", record) is None
    ((path, payload, key),) = primary["posts"]
    assert path == "/ragon/v1/nodes/forgejo" and key == "sk-ragon-node"
    assert payload["redirect_uris"] == ["http://box.local:3100/forge/user/oauth2/ragon/callback"]
    assert kept.secrets[module.SECRET_SECRET] not in json.dumps(payload)
    assert primary["stored"] == []


def test_a_secondary_without_a_service_key_says_so_and_changes_nothing(primary, kept):
    primary["pinned"] = "p-1"
    record, _ = ForgeOauthClient.register("n1", "http://box.local:3100/forge/")
    assert "no service key" in ForgeOauthClient.put_client("n1", record)
    assert primary["posts"] == [] and kept.state == {}


def test_a_refusing_or_unreachable_primary_leaves_local_sign_in(primary, kept, monkeypatch):
    primary["key"] = "sk-ragon-node"

    def refused(cls, path, payload=None, key=None):
        if path == module.DISCOVERY_PATH:
            return {"issuer": ISSUER}
        raise urllib.error.HTTPError(path, 403, "forbidden", {}, None)

    monkeypatch.setattr(ForgeOauthClient, "local_json", classmethod(refused))
    record, _ = ForgeOauthClient.register("n1", "http://box.local:3100/forge/")
    primary["pinned"] = "p-1"
    problem = ForgeOauthClient.put_client("n1", record)
    assert "HTTP 403" in problem and "an admin registers it" in problem
    primary["pinned"] = None

    def down(cls, path, payload=None, key=None):
        raise OSError("connection refused")

    monkeypatch.setattr(ForgeOauthClient, "local_json", classmethod(down))
    lines, changed = ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    assert not changed and "primary could not be reached" in lines[0]
    assert primary["sources"] == []


def test_a_source_forgejo_refuses_is_retried_loudly_and_again_next_time(primary, kept, monkeypatch):
    tries = []
    monkeypatch.setattr(
        ForgeOauthClient,
        "ensure_source",
        classmethod(lambda c, issuer: tries.append(issuer) or "x509: unknown authority"),
    )
    monkeypatch.setattr(module.time, "sleep", lambda s: None)
    kept.state[module.STATE_TRUST] = ISSUER
    lines, changed = ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    assert not changed and lines[0].startswith("❌") and "did not take" in lines[0]
    assert "x509: unknown authority" in lines[0] and "tries again" in lines[0]
    assert len(tries) == module.SOURCE_ATTEMPTS
    assert module.STATE_ISSUER not in kept.state
    ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    assert len(tries) == 2 * module.SOURCE_ATTEMPTS


def test_a_source_taken_on_a_later_try_counts(primary, kept, monkeypatch):
    answers = ["not answering yet", None]
    monkeypatch.setattr(
        ForgeOauthClient, "ensure_source", classmethod(lambda c, issuer: answers.pop(0))
    )
    monkeypatch.setattr(module.time, "sleep", lambda s: None)
    kept.state[module.STATE_TRUST] = ISSUER
    _, changed = ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")
    assert changed and kept.state[module.STATE_ISSUER] == ISSUER


def test_the_container_reaches_the_issuer_by_its_address_and_trusts_its_ca(
    kept, monkeypatch, tmp_path
):
    assert ForgeOauthClient.container_arguments() == ([], [], {})
    # The issuer to trust is known before the source is added: that start must have the CA.
    kept.state[module.STATE_TRUST] = ISSUER
    monkeypatch.setattr(
        module.socket,
        "getaddrinfo",
        lambda host, port, proto=0: [
            (0, 0, 0, "", ("127.0.1.1", 0)),
            (0, 0, 0, "", ("fd00::5", 0, 0, 0)),
            (0, 0, 0, "", ("192.168.1.5", 0)),
        ],
    )
    ca = tmp_path / "ca.pem"
    monkeypatch.setattr(ForgeOauthClient, "ca_file", classmethod(lambda c, issuer: None))
    assert ForgeOauthClient.container_arguments() == ([("primary.local", "192.168.1.5")], [], {})
    ca.write_text("pem", encoding="utf-8")
    monkeypatch.setattr(ForgeOauthClient, "ca_file", classmethod(lambda c, issuer: ca))
    _hosts, mounts, env = ForgeOauthClient.container_arguments()
    assert mounts == [(str(ca), "/etc/ragon-ca/ca.pem")]
    assert env == {"SSL_CERT_DIR": "/etc/ssl/certs:/etc/ragon-ca"}


def test_a_name_that_does_not_resolve_adds_no_host(monkeypatch):
    def fail(host, port, proto=0):
        raise OSError("no such name")

    monkeypatch.setattr(module.socket, "getaddrinfo", fail)
    assert ForgeOauthClient.resolve("primary.local") is None


def test_the_ca_is_the_pinned_one_on_a_secondary(monkeypatch, tmp_path):
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.node_settings import NodeSettings

    pinned = tmp_path / "pinned.pem"
    pinned.write_text("pem", encoding="utf-8")
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda c: "p-1"))
    monkeypatch.setattr(AccountsSecondary, "ca_path", classmethod(lambda c, node_id: pinned))
    assert ForgeOauthClient.ca_file("https://primary.local:8000") == pinned


@pytest.mark.parametrize(
    ("issuer", "shown"),
    [
        ("https://primary.local:8000", "machine-ca.pem"),
        ("https://primary.local", "door-ca.pem"),
        ("https://ragon-0123abcd.netbird.selfhosted", "machine-ca.pem"),
    ],
)
def test_the_container_trusts_the_authority_that_the_issuers_port_shows(monkeypatch, issuer, shown):
    """Tracker #2476: the pin of a node first met at the door is its cluster's authority."""
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.node_settings import NodeSettings

    folder = AccountsSecondary.ca_path("p-1").parent
    folder.mkdir(parents=True)
    for name in ("ca.pem", "machine-ca.pem", "door-ca.pem"):
        (folder / name).write_text(name, encoding="utf-8")
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda c: "p-1"))
    monkeypatch.setattr(module.socket, "getaddrinfo", lambda *a, **k: [])
    ForgeSettings.update_state(**{module.STATE_TRUST: issuer})
    _hosts, mounts, _env = ForgeOauthClient.container_arguments()
    assert mounts == [(str(folder / shown), "/etc/ragon-ca/ca.pem")]


FORGE_GATEWAY = "172.30.0.1"


def forge_network(cls, argv, timeout=120, input_text=None):
    """`docker network inspect` of the forge's own bridge: its gateway."""
    assert argv[:2] == ["network", "inspect"] and argv[2] == cls.network
    return subprocess.CompletedProcess(argv, 0, stdout=f"fd00:30::1\n{FORGE_GATEWAY}\n", stderr="")


@pytest.mark.parametrize(
    ("closed", "pinned", "address"),
    [
        (False, None, "192.168.1.5"),
        (True, None, FORGE_GATEWAY),
        # A leftover of 0.9.8 on a following node names another machine: never this one's bridge.
        (True, "p-1", "192.168.1.5"),
    ],
)
def test_with_the_model_port_closed_the_container_asks_the_issuer_at_its_own_gateway(
    kept, monkeypatch, closed, pinned, address
):
    """Tracker #2463: the closed gate listens on loopback and Docker's gateways, not on the LAN."""
    from dreamference.node.node_settings import NodeSettings
    from dreamference.vllm_server.model_gate import ModelGate

    monkeypatch.setattr(ModelGate, "local_only", classmethod(lambda c: closed))
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda c: pinned))
    monkeypatch.setattr(module.ForgeContainer, "docker", classmethod(forge_network))
    monkeypatch.setattr(ForgeOauthClient, "resolve", classmethod(lambda c, host: "192.168.1.5"))
    monkeypatch.setattr(ForgeOauthClient, "ca_file", classmethod(lambda c, issuer: None))
    kept.state[module.STATE_TRUST] = ISSUER
    assert ForgeOauthClient.container_arguments() == ([("primary.local", address)], [], {})


def test_a_closed_port_and_no_word_from_docker_adds_no_address_and_says_so(
    kept, monkeypatch, capsys
):
    """Tracker #2463: the LAN address would be refused, so none is given."""
    monkeypatch.setattr(ForgeOauthClient, "port_closed", classmethod(lambda c: True))
    monkeypatch.setattr(
        module.ForgeContainer,
        "docker",
        classmethod(lambda c, argv, *a, **k: subprocess.CompletedProcess(argv, 1, "", "no daemon")),
    )
    monkeypatch.setattr(ForgeOauthClient, "ca_file", classmethod(lambda c, issuer: None))
    kept.state[module.STATE_TRUST] = ISSUER
    assert ForgeOauthClient.container_arguments() == ([], [], {})
    assert "cannot ask primary.local" in capsys.readouterr().out


@pytest.fixture
def loaded(primary, kept, monkeypatch, tmp_path):
    """A forge whose source was loaded once, and the primary's gate with a certificate of its own CA."""
    folder = ModelGateTls.ensure(tmp_path / "tls", ["primary.local"])
    gate = ThreadingHTTPServer(("127.0.0.1", 0), Discovery)
    gate.socket = ModelGateTls.server_context(folder).wrap_socket(gate.socket, server_side=True)
    threading.Thread(target=gate.serve_forever, daemon=True).start()
    issuer = f"https://primary.local:{gate.server_port}"
    monkeypatch.setattr(ForgeOauthClient, "issuer", classmethod(lambda c: issuer))
    monkeypatch.setattr(ForgeOauthClient, "port_closed", classmethod(lambda c: False))
    monkeypatch.setattr(ForgeOauthClient, "resolve", classmethod(lambda c, host: "127.0.0.1"))
    primary["ca"] = folder / "ca.pem"
    monkeypatch.setattr(ForgeOauthClient, "ca_file", classmethod(lambda c, i: primary["ca"]))
    kept.state.update({module.STATE_TRUST: issuer, module.STATE_ISSUER: issuer})
    kept.state[module.STATE_CLIENT] = "forgejo-n1"
    primary["listing"] = "ID  Name   Type\n1   ragon  OAuth2\n"
    monkeypatch.setattr(
        module.ForgeContainer,
        "forgejo",
        classmethod(lambda c, a, timeout=300: fake_forgejo([], primary["listing"])(a)),
    )
    yield primary
    gate.shutdown()
    gate.server_close()


def ticks():
    return ForgeOauthClient.ensure("n1", "http://box.local:3100/forge/")


def test_a_forge_that_started_without_the_node_is_restarted_once_the_node_answers(loaded, kept):
    """Tracker #2898: the container keeps the address and the CA it was started with."""
    assert ticks() == ([], False)
    loaded["page"].broken = True
    lines, changed = ticks()
    assert changed and "restarting" in lines[0].lower()
    assert loaded["sources"] == []  # Forgejo has the source; only its start missed the node.
    # A restart that did not help is not repeated at every tick, and is said.
    lines, changed = ticks()
    assert not changed and lines[0].startswith("⚠️")
    kept.state[module.STATE_RELOAD] -= module.RELOAD_PAUSE_S
    assert ticks()[1]
    loaded["page"].broken = False
    assert ticks() == ([], False)


def test_a_forge_that_lost_its_source_gets_it_again(loaded, kept):
    """A restart alone would never bring it back."""
    loaded["page"].broken, loaded["listing"] = True, "ID  Name   Type\n"
    lines, changed = ticks()
    assert changed and "offers sign-in" in lines[0]
    assert loaded["sources"] == [kept.state[module.STATE_ISSUER]]
    assert module.STATE_RELOAD not in kept.state


@pytest.mark.parametrize("fault", ["down", "another CA", "no address"])
def test_a_forge_is_not_restarted_while_a_new_start_would_miss_the_node_too(
    loaded, kept, monkeypatch, tmp_path, fault
):
    with socket.socket() as closed:
        loaded["page"].broken = True
        if fault == "down":
            closed.bind(("127.0.0.1", 0))
            port = closed.getsockname()[1]
            issuer = f"https://primary.local:{port}"
            monkeypatch.setattr(ForgeOauthClient, "issuer", classmethod(lambda c: issuer))
            kept.state.update({module.STATE_TRUST: issuer, module.STATE_ISSUER: issuer})
        elif fault == "another CA":
            loaded["ca"] = ModelGateTls.ensure(tmp_path / "other", ["primary.local"]) / "ca.pem"
        else:
            monkeypatch.setattr(ForgeOauthClient, "resolve", classmethod(lambda c, host: None))
        lines, changed = ticks()
        assert not changed and lines[0].startswith("⚠️") and "ten minutes" in lines[0]
        assert module.STATE_RELOAD not in kept.state


def test_a_forge_that_does_not_answer_is_not_restarted_for_its_sign_in(loaded, monkeypatch):
    with socket.socket() as closed:
        closed.bind(("127.0.0.1", 0))
        monkeypatch.setattr(module.ForgeContainer, "http_port", closed.getsockname()[1])
        assert ticks() == ([], False)
