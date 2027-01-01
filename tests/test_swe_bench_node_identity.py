"""A SWE-bench task receives the node's route and independently trusted authority."""

import http.client
import json
import socket
import ssl
from itertools import pairwise
from urllib.parse import urlsplit

import pytest
from test_model_gate_auth import Engine, enforce, live, sign_in  # noqa: F401

from dreamference.node.service_key import ServiceKey
from dreamference.swe_bench import SweBenchNodeRoute, SweBenchRunner
from dreamference.swe_bench.swe_bench_docker import SweBenchDocker
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_service import NODE_FILE
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, ModelGateTls
from tests.test_swe_bench import _bench_clock, bench, run  # noqa: F401

GATEWAY = "127.0.0.1"
NAME = "gate.test"
INSTANCE = "acme__widget-1"


def prepare_gate(live_gate, accounts):
    state = live_gate["state"]
    (state / NODE_FILE).write_text(
        json.dumps(
            {
                "node_id": "fixture",
                "name": NAME,
                "primary_id": "fixture",
                "primary_name": NAME,
                "accounts": accounts,
            }
        ),
        encoding="utf-8",
    )
    model_gate.GATE_DIR.mkdir(parents=True, exist_ok=True)
    (model_gate.GATE_DIR / NODE_FILE).write_bytes((state / NODE_FILE).read_bytes())
    if accounts:
        enforce(live_gate, True)
        sign_in(live_gate)
        path = ServiceKey.path()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch(mode=0o600)
        path.write_text(live_gate["store"].mint_key("t-alice"), encoding="utf-8")
    Engine.release.set()
    Engine.seen.clear()


def options(command, option):
    return [value for flag, value in pairwise(command) if flag == option]


def task_container(machine, monkeypatch, live_gate):
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://{GATEWAY}:{live_gate['port']}")
    monkeypatch.setattr(SweBenchDocker, "ensure_network", lambda _name: GATEWAY)
    assert run(machine, instances=[INSTANCE], evaluate=False) == 0
    (command,) = [call for call in machine["docker"].calls if call[0] == "run"]
    name = command[command.index("--name") + 1]
    return machine["docker"].removed[name]["env"], options(command, "--add-host")


def fingerprint(path):
    return ModelGateTls.fingerprint(path.read_bytes()).replace(":", "").lower()


def ingress(environment, hosts, trusted_ca):
    endpoint = urlsplit(environment["DREAMFERENCE_VLLM_HOST"])
    assert endpoint.scheme == "https", "accounts-enabled task was given a plain HTTP URL"
    assert endpoint.hostname
    if endpoint.hostname != GATEWAY:
        assert f"{endpoint.hostname}:{GATEWAY}" in hosts
    for variable in ("NO_PROXY", "no_proxy"):
        assert endpoint.hostname in environment[variable].split(",")
    assert environment.get("RAGON_CLUSTER_FINGERPRINT", "").replace(":", "").lower() == fingerprint(
        trusted_ca
    ), "task was not given the host's trusted fingerprint"
    return endpoint


def tls_model_call(endpoint, environment, expected_ca, expected_leaf):
    """Use the task's route and pin when a standalone launcher is unavailable."""
    context = ssl.create_default_context(cafile=str(expected_ca))
    with socket.create_connection((GATEWAY, endpoint.port), timeout=5) as raw:
        try:
            tls = context.wrap_socket(raw, server_hostname=endpoint.hostname)
        except ssl.SSLCertVerificationError as error:
            raise ssl.SSLError(
                "The node did not prove the confirmed authority fingerprint"
            ) from error
        with tls:
            assert tls.getpeercert(binary_form=True) == ssl.PEM_cert_to_DER_cert(
                expected_leaf.read_text(encoding="ascii")
            )
            key = environment["RAGON_API_KEY"]
            tls.sendall(
                f"POST /v1/chat/completions HTTP/1.1\r\nHost: {endpoint.netloc}\r\n"
                f"Authorization: Bearer {key}\r\nContent-Type: application/json\r\n"
                "Content-Length: 2\r\nConnection: close\r\n\r\n{}".encode()
            )
            response = http.client.HTTPResponse(tls)
            response.begin()
            assert response.status == 200
            response.read()


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_task_session_starts_on_a_node_with_accounts(live, bench, monkeypatch):  # noqa: F811
    prepare_gate(live, True)
    tls = ModelGateTls.directory()
    environment, hosts = task_container(bench, monkeypatch, live)
    endpoint = ingress(environment, hosts, tls / CA_CERT)
    tls_model_call(endpoint, environment, tls / CA_CERT, tls / SERVER_CERT)
    assert len(Engine.seen) == 1


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_plain_info_cannot_supply_the_task_fingerprint(live, bench, monkeypatch, tmp_path):  # noqa: F811
    prepare_gate(live, True)
    trusted = ModelGateTls.directory() / CA_CERT
    other = ModelGateTls.ensure(tmp_path / "other", [NAME]) / CA_CERT
    service = live["service"]
    answer = service.node_info
    advertised = ModelGateTls.fingerprint(other.read_bytes())

    def node_info(*args, **kwargs):
        return dict(answer(*args, **kwargs), ca_fingerprint_sha256=advertised)

    monkeypatch.setattr(service, "node_info", node_info)
    connection = http.client.HTTPConnection(GATEWAY, live["port"], timeout=5)
    try:
        connection.request("GET", "/ragon/v1/info")
        response = connection.getresponse()
        assert response.status == 200
        assert json.load(response)["ca_fingerprint_sha256"] == advertised
    finally:
        connection.close()
    environment, _ = task_container(bench, monkeypatch, live)
    assert environment.get("RAGON_CLUSTER_FINGERPRINT", "").replace(":", "").lower() == fingerprint(
        trusted
    ), "task fingerprint must come from the trusted host record"


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_accounts_relay_preserves_the_nodes_tls_certificate(live, monkeypatch):  # noqa: F811
    prepare_gate(live, True)
    origin = f"https://{NAME}:{live['port']}"
    lanes = [{"host": origin}]
    # The relay runs outside the container, so give the host's resolver the fixture's DNS record.
    resolve = socket.getaddrinfo

    def getaddrinfo(host, *args, **kwargs):
        return resolve(GATEWAY if host == NAME else host, *args, **kwargs)

    monkeypatch.setattr(socket, "getaddrinfo", getaddrinfo)
    relays = SweBenchRunner.lane_relays(GATEWAY, lanes, origin, origin)
    try:
        endpoint = urlsplit(lanes[0]["model_url"])
        assert endpoint.scheme == "https", "accounts relay advertised a plain HTTP URL"
        assert endpoint.port != live["port"]
        tls_dir = ModelGateTls.directory()
        context = ssl.create_default_context(cafile=str(tls_dir / CA_CERT))
        with (
            socket.create_connection((GATEWAY, endpoint.port), timeout=5) as raw,
            context.wrap_socket(raw, server_hostname=NAME) as tls,
        ):
            assert tls.getpeercert(binary_form=True) == ssl.PEM_cert_to_DER_cert(
                (tls_dir / SERVER_CERT).read_text(encoding="ascii")
            )
    finally:
        for relay in relays:
            relay.close()


def test_a_node_without_accounts_keeps_its_http_model_url(live, bench, monkeypatch):  # noqa: F811
    prepare_gate(live, False)
    environment, _ = task_container(bench, monkeypatch, live)
    endpoint = urlsplit(environment["DREAMFERENCE_VLLM_HOST"])
    assert endpoint.scheme == "http"
    assert not environment.get("RAGON_CLUSTER_FINGERPRINT")
    connection = http.client.HTTPConnection(endpoint.hostname, endpoint.port, timeout=5)
    try:
        connection.request("POST", "/v1/chat/completions", body=b"{}")
        response = connection.getresponse()
        assert response.status == 200
        response.read()
    finally:
        connection.close()
    assert len(Engine.seen) == 1


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_wrong_fingerprint_stops_the_task_before_sending_credentials(
    live,  # noqa: F811
    bench,  # noqa: F811
    monkeypatch,
    tmp_path,
):
    prepare_gate(live, True)
    tls = ModelGateTls.directory()
    wrong = ModelGateTls.ensure(tmp_path / "wrong", [NAME]) / CA_CERT
    (tls / CA_CERT).write_bytes(wrong.read_bytes())
    received = []
    service = live["service"]
    parse = service.parse_head

    def record(head):
        request = parse(head)
        if request is not None:
            received.extend(
                name for name, _ in request[2] if name in (b"authorization", b"api-key")
            )
        return request

    monkeypatch.setattr(service, "parse_head", record)
    environment, hosts = task_container(bench, monkeypatch, live)
    endpoint = ingress(environment, hosts, tls / CA_CERT)
    with pytest.raises(ssl.SSLError, match="authority fingerprint"):
        tls_model_call(endpoint, environment, tls / CA_CERT, tls / SERVER_CERT)
    assert received == []
    assert Engine.seen == []


@pytest.mark.parametrize("live", ["tls"], indirect=True)
def test_no_task_starts_when_the_nodes_authority_cannot_be_read(live, bench, monkeypatch, capsys):  # noqa: F811
    prepare_gate(live, True)
    (ModelGateTls.directory() / CA_CERT).unlink()
    monkeypatch.setenv("DREAMFERENCE_VLLM_HOST", f"http://{GATEWAY}:{live['port']}")
    monkeypatch.setattr(SweBenchDocker, "ensure_network", lambda _name: GATEWAY)
    assert run(bench, instances=[INSTANCE], evaluate=False) == 1
    assert not [call for call in bench["docker"].calls if call[0] == "run"]
    assert "certificate authority cannot be read" in capsys.readouterr().out


def test_a_route_keeps_the_scheme_of_a_relayed_server_and_brackets_an_ipv6_gateway():
    relayed = SweBenchNodeRoute.relayed
    assert relayed("192.0.2.1", 40001, "https://node-b.local") == "https://192.0.2.1:40001"
    assert relayed("2001:db8::1", 40001, "http://node-b.local") == "http://[2001:db8::1]:40001"
    assert [SweBenchNodeRoute.port_of(f"{s}://node-b.local") for s in ("https", "http")] == [
        443,
        8000,
    ]
