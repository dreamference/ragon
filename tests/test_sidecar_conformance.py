"""The sidecar conformance suite (NODE_SIDECARS SC11).

C1 same interface, C2 loopback only,
C3 bounded memory, C4 a failed sidecar leaves the node ready, C5 models on first use.

Every check runs against a platform adapter. The stand-in node always runs (Linux, no docker);
`RAGON_SIDECAR_LIVE=<windows|macos|linux>` adds the live box's real loopback ports for the gate
rows (SC13, SC14). Set RAGON_IMAGE_SECRET to the test node's image credential and
RAGON_SIDECAR_PIDS to the JSON object mapping each role to its listener process.
RAGON_SIDECAR_PORTS maps a role (or `forge-ssh`) to another port than the recorded one;
`tests/forge_sidecar_live.py` boots a built forge on free ports and runs its cases that way.
C3 to C5 simulations specify pending behaviour; the production adapter checks below exercise
the available budget and status decisions.
"""

import json
import os
import socket
import subprocess
import sys
from types import SimpleNamespace

import pytest
import sidecar_conformance as sc
from conftest import REAL_HOME

from dreamference.chat import image_search_sidecar, searxng_sidecar, speech_sidecar
from dreamference.forge.forge_settings import HTTP_PORT, SSH_PORT
from dreamference.node.node_settings import NodeSettings

DATA = sc.load()
LIVE = os.environ.get("RAGON_SIDECAR_LIVE", "")
CASES = [(n, c) for n, s in DATA["sidecars"].items() for c in s["cases"]]


@pytest.fixture
def node():
    platform = sc.StandInPlatform()
    platform.start()
    yield platform
    platform.stop()


@pytest.fixture(params=["stand-in"] + ([LIVE] if LIVE else []))
def platform(request):
    if request.param == "stand-in":
        node = sc.StandInPlatform()
        node.start()
        yield node
        node.stop()
    else:
        yield sc.LivePlatform(request.param)


# C1 ---------------------------------------------------------------------------------------


@pytest.mark.parametrize(("sidecar", "case"), CASES, ids=[f"{n}-{c['name']}" for n, c in CASES])
def test_c1_recorded_request_gets_the_recorded_shape(platform, sidecar, case):
    base, headers = platform.base(sidecar), platform.headers(case)
    if platform.name == "stand-in":
        status, body, got = sc.request_full(base, case, headers)
    elif sidecar in sc.SEARCH_SIDECARS and sc.search_mode() == sc.RECORDED_SEARCH:
        status, body, got = sc.recorded_search_request(base, sidecar, case, headers)
    else:
        try:
            status, body, got = sc.paced_request(sc.LIVE_PACER, base, case, headers)
        except sc.LiveStoppedError as why:
            pytest.skip(str(why))
    assert sc.case_errors(case, status, body, got) == []


@pytest.mark.parametrize("text", ["", "unchecked", "unrelated speech"])
def test_c1_transcription_requires_the_recorded_word(text):
    case = DATA["sidecars"]["speech"]["cases"][0]
    with pytest.raises(AssertionError, match="missing recorded word"):
        sc.check_case(200, {"text": text}, case)


def test_c1_the_shape_checker_catches_a_drifted_answer():
    shape = {"results": [{"url": "str"}], "n": "int"}
    assert sc.shape_errors({"results": [{"url": "u"}], "n": 1}, shape) == []
    assert sc.shape_errors({"results": [], "n": 1}, shape) == ["$.results: empty list"]
    assert sc.shape_errors({"results": [{"url": 3}], "n": True}, shape) == [
        "$.results[0].url: expected str, got int",
        "$.n: expected int, got bool",
    ]
    assert sc.shape_errors({"results": [{}]}, shape) == [
        "$.results[0].url: missing",
        "$.n: missing",
    ]


def test_c1_recorded_ports_are_the_linux_sidecars_ports():
    ports = {n: s["port"] for n, s in DATA["sidecars"].items()}
    assert ports["search"] == searxng_sidecar.SEARXNG_HOST_PORT
    assert ports["image"] == image_search_sidecar.IMAGE_SEARCH_HOST_PORT
    assert ports["speech"] == speech_sidecar.STT_HOST_PORT
    assert (ports["forge"], DATA["sidecars"]["forge"]["extra_ports"]) == (HTTP_PORT, [SSH_PORT])


# C2 ---------------------------------------------------------------------------------------


def test_c2_stand_in_sidecars_listen_on_loopback_only(node):
    sockets = node.listening()
    assert len(sockets) == len(sc.SIDECARS)
    assert sc.non_loopback(sockets) == []


def test_c2_the_scan_fails_on_a_sidecar_bound_to_every_interface():
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    assert sc.non_loopback([(wide, 4321)]) == [(wide, 4321)]


def test_c2_the_scan_sees_a_plain_extra_listener():
    from ipaddress import IPv6Address

    wide = str(IPv6Address(0))
    assert sc.non_loopback([(wide, SSH_PORT), (wide, 4567)], {SSH_PORT}) == [(wide, 4567)]


@pytest.mark.parametrize("name", sc.SIDECARS)
def test_c2_live_node_listens_on_loopback_only_bar_declared_ports(name):
    if not LIVE:
        pytest.skip("RAGON_SIDECAR_LIVE not set: runs on each new platform's gate box")
    live = sc.LivePlatform(LIVE)
    declared = {live.port("forge"), live.port("forge-ssh")} if name == "forge" else set()
    assert sc.non_loopback(live.listening(name), declared) == []


@pytest.mark.skipif(not LIVE, reason="requires an installed forge on a gate node")
def test_live_forge_answers_git_over_ssh():
    live = sc.LivePlatform(LIVE)
    port = live.port("forge-ssh")
    # The forge's own process holds the port, so a system sshd cannot answer for it.
    assert port in {held for _, held in live.listening("forge")}
    with socket.create_connection((sc.LOOPBACK, port), timeout=10) as conn:
        conn.settimeout(10)
        assert conn.makefile("rb").readline(256).startswith(b"SSH-2.0-")


@pytest.mark.parametrize("module_command", ["image", "speech"])
def test_c2_linux_docker_publish_is_loopback(monkeypatch, module_command):
    monkeypatch.setattr(
        image_search_sidecar.ImageSearchSidecar, "secret", classmethod(lambda cls: "s")
    )
    argv = (
        image_search_sidecar.ImageSearchSidecar.run_command("http://v", "m", False)
        if module_command == "image"
        else speech_sidecar.SpeechSidecar.run_command()
    )
    published = [a for a in argv if a.count(":") == 2 and a[0].isdigit()]
    assert published
    assert all(a.startswith("127.0.0.1:") for a in published)


def test_c2_linux_search_publishes_on_loopback_when_not_advertised(monkeypatch):
    monkeypatch.setattr(NodeSettings, "advertised", classmethod(lambda cls: False))
    monkeypatch.setattr(searxng_sidecar.SearxngSidecar, "config_dir", classmethod(lambda cls: "/x"))
    argv = searxng_sidecar.SearxngSidecar.run_command()
    assert f"127.0.0.1:{searxng_sidecar.SEARXNG_HOST_PORT}:8080" in argv


# C3 ---------------------------------------------------------------------------------------


@pytest.mark.parametrize("name", ["linux", "windows", "macos"])
def test_c3_every_platform_entry_caps_every_sidecar(node, name):
    caps = node.caps(name)
    assert set(caps) == set(sc.SIDECARS)
    assert all(isinstance(v, int) and v > 0 for v in caps.values())


def test_c3_the_sum_is_subtracted_from_the_engine_budget(node):
    caps = node.caps("windows")
    assert node.engine_budget(65536, caps) == 65536 - sum(caps.values())
    assert node.engine_budget(65536, {}) == 65536


def test_c3_a_sidecar_command_carries_no_cap_of_its_own_on_the_new_platforms():
    # The caps are the registry's: the new platforms' sidecars take them from its entry, so the
    # Linux speech command (the stand-in for "code") names none.
    assert "--memory" not in " ".join(speech_sidecar.SpeechSidecar.run_command())


# C4 ---------------------------------------------------------------------------------------


@pytest.mark.parametrize("broken", sc.SIDECARS)
def test_c4_a_broken_sidecar_leaves_the_node_ready_and_the_others_serving(broken):
    node = sc.StandInPlatform()
    node.broken = {broken}
    node.start()
    try:
        status = node.status()
        assert status["ready"] is True
        assert status["sidecars"][broken].startswith("failed")
        assert node.feature(broken).startswith("not available on this node")
        assert "sidecar is not running" in node.feature(broken)
        for other in set(sc.SIDECARS) - {broken}:
            assert status["sidecars"][other] == "running"
            assert node.feature(other) == "ok"
    finally:
        node.stop()


def test_c4_every_sidecar_has_a_state_line_in_node_status(node):
    assert set(node.status()["sidecars"]) == set(sc.SIDECARS) == set(DATA["not_available"])


# C5 ---------------------------------------------------------------------------------------


def test_c5_models_download_on_first_use_after_consent_once(node):
    assert node.first_use("speech") == "ok"
    assert node.first_use("speech") == "ok"
    assert node.prompts == ["speech-model"]
    assert node.downloads == ["speech-model"]


def test_c5_declined_consent_downloads_nothing_and_asks_again(node):
    node.consent = False
    assert node.first_use("image") == "declined"
    assert node.first_use("image") == "declined"
    assert node.downloads == [] and node.prompts == ["image-embedder"] * 2


def test_c5_search_and_forge_have_no_model_to_download(node):
    assert node.first_use("search") == node.first_use("forge") == "ok"
    assert node.prompts == []


def test_c5_pull_sidecars_fetches_ahead_so_first_use_never_prompts(node):
    node.pull_sidecars()
    assert sorted(node.downloads) == ["image-embedder", "speech-model"]
    assert node.first_use("image") == node.first_use("speech") == "ok"
    assert node.prompts == []
    node.pull_sidecars()
    assert len(node.downloads) == 2


def test_wired_for_each_new_platform():
    # The live adapter reads the same recorded cases; the gate rows set RAGON_SIDECAR_LIVE.
    live = sc.LivePlatform("windows")
    assert live.base("search") == "http://127.0.0.1:8888"


def test_live_ports_move_only_where_the_environment_says(monkeypatch):
    live = sc.LivePlatform("windows")
    monkeypatch.setenv("RAGON_SIDECAR_PORTS", '{"forge": 41001, "forge-ssh": 41002}')
    assert live.base("forge") == "http://127.0.0.1:41001"
    assert live.port("forge-ssh") == 41002
    assert live.base("speech") == "http://127.0.0.1:8100"
    monkeypatch.delenv("RAGON_SIDECAR_PORTS")
    assert (live.port("forge"), live.port("forge-ssh")) == (HTTP_PORT, SSH_PORT)


@pytest.mark.parametrize(
    "moved", ["[]", '{"forgejo": 41001}', '{"forge": "41001"}', '{"forge": 0}']
)
def test_live_ports_refuse_a_map_they_cannot_use(monkeypatch, moved):
    monkeypatch.setenv("RAGON_SIDECAR_PORTS", moved)
    with pytest.raises(ValueError, match="RAGON_SIDECAR_PORTS"):
        sc.LivePlatform("windows").port("forge")


@pytest.mark.parametrize("pids", [{"forge": 12}, {"speech": 12, "other": 13}, {"speech": 0}])
def test_live_scan_refuses_a_process_map_without_the_sidecar(pids):
    with pytest.raises(ValueError, match="invalid sidecar process map"):
        sc.LivePlatform("windows", pids=pids).listening("speech", process=lambda pid: None)


def test_speech_refuses_the_old_raw_placeholder(node):
    status, _ = sc.request(
        node.base("speech"),
        {"method": "POST", "path": "/v1/audio/transcriptions", "raw_body": "RIFF-conformance-clip"},
    )
    assert status == 422


@pytest.mark.parametrize("status", [200, 403])
def test_chunked_response_limit_before_json(monkeypatch, status):
    import io
    from http.client import HTTPResponse

    # Exercise HTTPResponse's transfer decoding without binding any port.
    data = b'"' + b"x" * 1048576 + b'"'
    wire = (
        f"HTTP/1.1 {status} reply\r\nTransfer-Encoding: chunked\r\n\r\n{len(data):x}\r\n".encode()
        + data
        + b"\r\n0\r\n\r\n"
    )

    class Socket:
        def makefile(self, mode):
            return io.BytesIO(wire)

    response = HTTPResponse(Socket())
    response.begin()
    with pytest.raises(ValueError, match="limit"):
        sc.decode_response(response)


@pytest.mark.parametrize("base", ["http://sidecar.invalid", f"https://{sc.LOOPBACK}"])
def test_request_refuses_the_destination_before_connecting(base, monkeypatch):
    from unittest.mock import Mock

    connection = Mock()
    monkeypatch.setattr(sc, "HTTPConnection", connection)
    case = DATA["sidecars"]["image"]["cases"][1]
    with pytest.raises(ValueError, match="loopback"):
        sc.request(base, case, sc.image_headers(case, "test-node-value"))
    connection.assert_not_called()


@pytest.mark.parametrize("token", ["v" * 1025, "caf\u00e9"], ids=["oversized", "non-ascii"])
def test_image_headers_refuses_unusable_credentials(token):
    case = DATA["sidecars"]["image"]["cases"][1]
    with pytest.raises(ValueError, match="credential"):
        sc.image_headers(case, token)


def test_live_credential_and_invalid_case_remain_distinct():
    cases = DATA["sidecars"]["image"]["cases"]
    live = sc.LivePlatform("linux", image_token="test-node-value")
    assert live.headers(cases[1])["X-Ragon-Image-Token"] == "test-node-value"
    invalid = live.headers(cases[2])["X-Ragon-Image-Token"]
    assert invalid and invalid != "test-node-value"
    assert (
        sc.LivePlatform("linux", image_token=invalid).headers(cases[2])["X-Ragon-Image-Token"]
        != invalid
    )
    with pytest.raises(ValueError, match="credential"):
        sc.LivePlatform("linux", image_token="").headers(cases[1])


def test_live_scan_includes_unexpected_ports_only_for_the_owning_sidecar():
    def connection(port):
        return SimpleNamespace(status="LISTEN", laddr=SimpleNamespace(ip=sc.LOOPBACK, port=port))

    class Process:
        def __init__(self, pid):
            self.pid = pid

        def net_connections(self, kind):
            return [connection(self.pid), connection(4567)]

    live = sc.LivePlatform(
        "linux", pids={name: data["port"] for name, data in DATA["sidecars"].items()}
    )
    no_docker = SimpleNamespace(process_iter=lambda attrs: [], net_connections=lambda kind: [])
    assert live.listening("speech", process=Process, system=no_docker) == [
        (sc.LOOPBACK, DATA["sidecars"]["speech"]["port"]),
        (sc.LOOPBACK, 4567),
    ]


def _other_users_node(listeners, proxies, unread=()):
    """Stand in for psutil as the node's user sees it: other users' sockets have no owner.

    `unread` are port proxies whose command line is closed too.
    """
    import psutil

    class Denied:
        def __init__(self, pid):
            self.pid = pid

        def net_connections(self, kind):
            raise psutil.AccessDenied(self.pid)

    commands = {
        pid: f"/usr/bin/docker-proxy -proto tcp -host-ip {ip} -host-port {port} "
        f"-container-ip {container} -container-port 80".split()
        for pid, (ip, port, container) in proxies.items()
    }
    commands[1] = ["/sbin/init"]
    commands[2] = []
    commands.update(dict.fromkeys(unread))
    return SimpleNamespace(
        Process=Denied,
        process_iter=lambda attrs: [
            SimpleNamespace(
                pid=pid,
                info={
                    "name": "docker-proxy" if pid in proxies or pid in unread else "other",
                    "cmdline": words,
                },
            )
            for pid, words in commands.items()
        ],
        net_connections=lambda kind: [
            SimpleNamespace(status="LISTEN", laddr=SimpleNamespace(ip=ip, port=port), pid=None)
            for ip, port in listeners
        ],
    )


def _scan(node, sidecar="speech", pid=700):
    live = sc.LivePlatform("linux", pids=dict.fromkeys(sc.SIDECARS, pid))
    return live.listening(sidecar, process=node.Process, system=node)


SPEECH_PORT = DATA["sidecars"]["speech"]["port"]


def test_live_scan_reads_a_port_proxy_of_another_user(recwarn):
    listeners = [(sc.LOOPBACK, SPEECH_PORT), (sc.LOOPBACK, 4567)]
    proxies = {
        700: (sc.LOOPBACK, SPEECH_PORT, "192.0.2.2"),
        701: (sc.LOOPBACK, 4567, "192.0.2.3"),
    }
    assert _scan(_other_users_node(listeners, proxies)) == [(sc.LOOPBACK, SPEECH_PORT)]
    assert not recwarn.list


def test_live_scan_finds_what_another_users_container_publishes_too_widely():
    from ipaddress import IPv4Address, IPv6Address

    wide, wide6 = str(IPv4Address(0)), str(IPv6Address(0))
    # A second port of the same container.
    proxies = {
        700: (sc.LOOPBACK, SPEECH_PORT, "192.0.2.2"),
        701: (wide, 4567, "192.0.2.2"),
    }
    node = _other_users_node([(sc.LOOPBACK, SPEECH_PORT), (wide, 4567)], proxies)
    assert sc.non_loopback(_scan(node)) == [(wide, 4567)]
    # The recorded port itself, whatever the command line says.
    del proxies[701]
    node = _other_users_node([(sc.LOOPBACK, SPEECH_PORT), (wide6, SPEECH_PORT)], proxies)
    with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide6} port {SPEECH_PORT}$"):
        _scan(node)
    # A proxy whose socket is gone.
    with pytest.raises(ValueError, match="does not own"):
        _scan(_other_users_node([], proxies))


def test_live_scan_names_the_sockets_it_cannot_attribute():
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    listeners = [(sc.LOOPBACK, SPEECH_PORT), (wide, 4567), (sc.LOOPBACK, 4568)]
    proxies = {700: (sc.LOOPBACK, SPEECH_PORT, "192.0.2.2")}
    named = f"cannot be told: {sc.LOOPBACK} port 4568, {wide} port 4567$"
    if wide < sc.LOOPBACK:
        named = f"cannot be told: {wide} port 4567, {sc.LOOPBACK} port 4568$"
    with pytest.warns(UserWarning, match=named):
        assert _scan(_other_users_node(listeners, proxies)) == [(sc.LOOPBACK, SPEECH_PORT)]
    with pytest.raises(ValueError, match=f"process 1 is another user's.*{named}"):
        _scan(_other_users_node(listeners, proxies), pid=1)


def _readable(node, own):
    """The same node seen by a user who may read the scanned process's sockets, `own`."""
    sockets = [
        SimpleNamespace(status="LISTEN", laddr=SimpleNamespace(ip=ip, port=port))
        for ip, port in own
    ]
    node.Process = lambda pid: SimpleNamespace(net_connections=lambda kind: sockets)
    return node


def test_live_scan_checks_a_readable_proxys_siblings_too():
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    own = (sc.LOOPBACK, SPEECH_PORT)
    proxies = {700: (*own, "192.0.2.2"), 701: (wide, 4567, "192.0.2.2")}
    node = _readable(_other_users_node([own, (wide, 4567)], proxies), [own])
    assert _scan(node) == [own, (wide, 4567)]


def test_live_scan_tells_containers_apart_by_address_not_only_by_port(recwarn):
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    own, other = (sc.LOOPBACK, SPEECH_PORT), ("192.0.2.9", 4567)
    proxies = {
        700: (*own, "192.0.2.2"),
        701: (sc.LOOPBACK, 4567, "192.0.2.2"),
        702: (*other, "192.0.2.3"),
    }
    listeners = [own, (sc.LOOPBACK, 4567), other]
    assert _scan(_other_users_node(listeners, proxies)) == listeners[:2]
    assert not recwarn.list
    # One that no proxy names, on a port the container publishes, fails.
    with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide} port 4567$"):
        _scan(_other_users_node([*listeners, (wide, 4567)], proxies))


@pytest.mark.parametrize("readable", [False, True])
def test_live_scan_fails_on_a_wildcard_listener_that_may_be_a_sidecars(readable):
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    own = (sc.LOOPBACK, SPEECH_PORT)
    proxies = {700: (*own, "192.0.2.2")}

    def scan(at, unread=()):
        node = _other_users_node([own, at], proxies, unread)
        return _scan(_readable(node, [own]) if readable else node)

    # Another sidecar's recorded port; then any port, while a port proxy cannot be read.
    port = DATA["sidecars"]["search"]["port"]
    with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide} port {port}$"):
        scan((wide, port))
    with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide} port 4567$"):
        scan((wide, 4567), unread=[701])
    with pytest.warns(UserWarning, match="port 4567$"):
        assert scan((sc.LOOPBACK, 4567), unread=[701]) == [own]


@pytest.mark.parametrize("port", [HTTP_PORT, SSH_PORT])
@pytest.mark.parametrize("sidecar", ["forge", "speech"])
def test_live_scan_fails_on_an_unowned_wildcard_on_a_port_the_forge_may_open(port, sidecar):
    from ipaddress import IPv6Address

    wide6 = str(IPv6Address(0))
    own = [(sc.LOOPBACK, HTTP_PORT), (sc.LOOPBACK, SSH_PORT), (sc.LOOPBACK, SPEECH_PORT)]
    proxies = {
        700: (*own[0], "192.0.2.2"),
        701: (*own[1], "192.0.2.2"),
        702: (*own[2], "192.0.2.3"),
    }
    node = _other_users_node([*own, (wide6, port)], proxies)
    live = sc.LivePlatform("linux", pids={**dict.fromkeys(sc.SIDECARS, 702), "forge": 700})
    with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide6} port {port}$"):
        live.listening(sidecar, process=node.Process, system=node)
    # The same socket held by the forge's own proxy is left to the caller's exception.
    node = _other_users_node([*own, (wide6, port)], {**proxies, 703: (wide6, port, "192.0.2.2")})
    live = sc.LivePlatform("linux", pids={**dict.fromkeys(sc.SIDECARS, 702), "forge": 700})
    found = live.listening("forge", process=node.Process, system=node)
    assert sc.non_loopback(found) == [(wide6, port)]
    assert sc.non_loopback(found, {HTTP_PORT, SSH_PORT}) == []


def _native_node(extra):
    """Four sidecars that are the user's own processes, plus the unowned sockets `extra`."""
    ports = {name: data["port"] for name, data in DATA["sidecars"].items()}
    node = _other_users_node(extra, {})
    node.Process = lambda pid: SimpleNamespace(
        net_connections=lambda kind: [
            SimpleNamespace(status="LISTEN", laddr=SimpleNamespace(ip=sc.LOOPBACK, port=pid))
        ]
    )
    return node, sc.LivePlatform("linux", pids=ports)


def test_live_scan_of_native_processes_fails_on_an_unowned_wildcard_on_a_recorded_port():
    from ipaddress import IPv6Address

    wide6 = str(IPv6Address(0))
    node, live = _native_node([(wide6, SPEECH_PORT)])
    for name in sc.SIDECARS:
        with pytest.raises(ValueError, match=f"may be a sidecar's.*{wide6} port {SPEECH_PORT}$"):
            live.listening(name, process=node.Process, system=node)


def test_live_scan_looks_at_the_machine_once_for_all_sidecars(recwarn):
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    node, live = _native_node([(wide, 4567)])
    listing, looks = node.net_connections, []
    node.net_connections = lambda kind: looks.append(kind) or listing(kind)
    for name in sc.SIDECARS:
        port = DATA["sidecars"][name]["port"]
        found = live.listening(name, process=node.Process, system=node)
        assert found == [(sc.LOOPBACK, port)]
    assert looks == ["tcp"]
    assert [str(w.message) for w in recwarn.list] == [
        f"listening sockets whose owner cannot be told: {wide} port 4567"
    ]


def _macos_unprivileged_node(netstat_lines: list[str], owned: dict[int, list[tuple[str, int]]]):
    """Stand in for macOS without root: system.net_connections raises AccessDenied."""
    import psutil

    def denied_net_connections(kind):
        raise psutil.AccessDenied(0)

    def proc(pid):
        if pid not in owned:
            raise psutil.AccessDenied(pid)
        return SimpleNamespace(
            net_connections=lambda kind: [
                SimpleNamespace(status="LISTEN", laddr=SimpleNamespace(ip=ip, port=port))
                for ip, port in owned[pid]
            ]
        )

    header = [
        "Active Internet connections (including servers)",
        "Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)",
    ]
    system = SimpleNamespace(
        pids=lambda: [1, *sorted(owned)],
        process_iter=lambda attrs: [],
        net_connections=denied_net_connections,
        netstat=lambda: "\n".join([*header, *netstat_lines]) + "\n",
    )
    return system, proc


def test_live_scan_without_root_uses_netstat_and_readable_processes(recwarn):
    from ipaddress import IPv4Address

    wide = str(IPv4Address(0))
    owned = {
        500: [(sc.LOOPBACK, HTTP_PORT), (sc.LOOPBACK, SSH_PORT)],
        501: [("fe80:1::1", 49152), ("::", 49153)],
    }
    lines = [
        f"tcp4       0      0  {sc.LOOPBACK}.{HTTP_PORT}       *.*                    LISTEN",
        f"tcp4       0      0  {sc.LOOPBACK}.{SSH_PORT}        *.*                    LISTEN",
        "tcp6       0      0  fe80::1%lo0.49152      *.*                    LISTEN",
        "tcp46      0      0  *.49153                *.*                    LISTEN",
        "tcp4       0      0  *.22                   *.*                    LISTEN",
        f"tcp4       0      0  *.{DATA['sidecars']['search']['port']}                 *.*                    LISTEN",
        f"tcp4       0      0  {sc.LOOPBACK}.55000      {sc.LOOPBACK}.{HTTP_PORT}       ESTABLISHED",
        "tcp4       0      0  *.*                    *.*",
    ]
    system, proc = _macos_unprivileged_node(lines, owned)
    live = sc.LivePlatform("macos", pids={"forge": 500})
    assert live.listening("forge", process=proc, system=system) == owned[500]
    search_port = DATA["sidecars"]["search"]["port"]
    assert [str(w.message) for w in recwarn.list] == [
        f"listening sockets whose owner cannot be told: {wide} port 22, {wide} port {search_port}"
    ]


def test_live_scan_without_root_fails_on_unowned_wildcard_or_unreadable_daemon():
    system, proc = _macos_unprivileged_node(
        [
            f"tcp4       0      0  {sc.LOOPBACK}.{HTTP_PORT}       *.*                    LISTEN",
            f"tcp6       0      0  *.{SSH_PORT}                 *.*                    LISTEN",
        ],
        {500: [(sc.LOOPBACK, HTTP_PORT)]},
    )
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with pytest.raises(ValueError, match=f"may be a sidecar's.*:: port {SSH_PORT}$"):
        live.listening("forge", process=proc, system=system)
    # Another user's native LaunchDaemon cannot be read without root.
    system, proc = _macos_unprivileged_node(
        [f"tcp4       0      0  {sc.LOOPBACK}.{HTTP_PORT}       *.*                    LISTEN"],
        {},
    )
    live = sc.LivePlatform("macos", pids={"forge": 412})
    with pytest.raises(ValueError, match="process 412 is another user's"):
        live.listening("forge", process=proc, system=system)


@pytest.mark.parametrize(
    "bad",
    [
        "garbage without header\n",
        "Proto\ntcp4 0 0 127.0.0.1:3200 *.* LISTEN\n",
        "Proto\ntcp4 0 0 *.bad *.* LISTEN\n",
        "Proto\ntcp4 0 0 *.70000 *.* LISTEN\n",
        "Proto\ntcp4 0 0 badhost.3200 *.* LISTEN\n",
        "Proto\ntcp9 0 0 *.3200 *.* LISTEN\n",
        "Proto\ntcp4 0 0\n",
    ],
)
def test_live_scan_without_root_refuses_unreadable_netstat_output(bad):
    system, proc = _macos_unprivileged_node([], {500: [(sc.LOOPBACK, HTTP_PORT)]})
    system.netstat = lambda: bad
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with pytest.raises(ValueError, match="unreadable netstat"):
        live.listening("forge", process=proc, system=system)


def _silent_netstat_node(monkeypatch, held_at):
    """An unprivileged macOS node whose netstat prints nothing, with one LAN address."""
    owned = {500: [(sc.LOOPBACK, HTTP_PORT), (sc.LOOPBACK, SSH_PORT)]}
    system, proc = _macos_unprivileged_node([], owned)
    system.netstat = lambda: ""
    lan = SimpleNamespace(family=socket.AF_INET, address="192.0.2.7")
    loop = SimpleNamespace(family=socket.AF_INET, address=sc.LOOPBACK)
    system.net_if_addrs = lambda: {"lo0": [loop], "en0": [lan]}
    asked = []
    monkeypatch.setattr(sc, "_port_held", lambda *at: asked.append(at) or at in held_at)
    return system, proc, asked


def test_live_scan_with_a_silent_netstat_probes_the_sidecar_ports(monkeypatch):
    system, proc, asked = _silent_netstat_node(monkeypatch, set())
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with pytest.warns(UserWarning, match="netstat printed nothing"):
        live.listening("forge", process=proc, system=system)
    assert sorted(asked) == sorted(("192.0.2.7", port) for port in (HTTP_PORT, SSH_PORT))


def test_a_silent_netstat_never_counts_as_no_listener(monkeypatch):
    system, proc, _ = _silent_netstat_node(monkeypatch, {("192.0.2.7", SSH_PORT)})
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with (
        pytest.warns(UserWarning, match="netstat printed nothing"),
        pytest.raises(ValueError, match=f"may be a sidecar's.*192.0.2.7 port {SSH_PORT}$"),
    ):
        live.listening("forge", process=proc, system=system)


def test_a_silent_netstat_with_an_unread_port_proxy_refuses(monkeypatch):
    system, proc, _ = _silent_netstat_node(monkeypatch, set())
    proxy = SimpleNamespace(pid=9, info={"name": "docker-proxy", "cmdline": ["docker-proxy"]})
    system.process_iter = lambda attrs: [proxy]
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with pytest.raises(ValueError, match="a port proxy cannot be read"):
        live.listening("forge", process=proc, system=system)


def test_a_silent_netstat_and_no_interface_listed_refuses(monkeypatch):
    system, proc, _ = _silent_netstat_node(monkeypatch, set())
    system.net_if_addrs = dict
    live = sc.LivePlatform("macos", pids={"forge": 500})
    with (
        pytest.warns(UserWarning, match="netstat printed nothing"),
        pytest.raises(ValueError, match="no network interface is listed"),
    ):
        live.listening("forge", process=proc, system=system)


def test_port_probe_tells_a_held_port_from_a_free_one(claim):
    port = claim()
    with socket.create_server((sc.LOOPBACK, port)):
        assert sc._port_held(sc.LOOPBACK, port)
    assert not sc._port_held(sc.LOOPBACK, port)


def test_live_scan_without_root_reads_whole_ipv6_addresses(monkeypatch, recwarn):
    """Without `-l`, netstat on macOS cuts an IPv6 address to 16 characters."""
    linked, routed = "fe80::1234:5678:9abc:def0%en0", "2001:db8::1234:5678"
    owned = {500: [(sc.LOOPBACK, HTTP_PORT), (routed, SSH_PORT)]}
    system, proc = _macos_unprivileged_node([], owned)
    delattr(system, "netstat")

    def netstat(command, **_):
        rows = ["Proto Recv-Q Send-Q  Local Address  Foreign Address  (state)"]
        for ip, port in [*owned[500], (linked, 7000)]:
            shown = ip if "-l" in command else ip[:16]
            rows.append(f"tcp{6 if ':' in ip else 4} 0 0 {shown}.{port} *.* LISTEN")
        return subprocess.CompletedProcess(command, 0, "\n".join(rows) + "\n", "")

    monkeypatch.setattr(sc.shutil, "which", lambda name: name)
    monkeypatch.setattr(sc.subprocess, "run", netstat)
    live = sc.LivePlatform("macos", pids={"forge": 500})
    assert live.listening("forge", process=proc, system=system) == owned[500]
    assert [str(w.message) for w in recwarn.list] == [
        f"listening sockets whose owner cannot be told: {linked} port 7000"
    ]


def test_live_scan_without_root_refuses_missing_or_failing_netstat(monkeypatch, tmp_path):
    system, proc = _macos_unprivileged_node([], {500: [(sc.LOOPBACK, HTTP_PORT)]})
    delattr(system, "netstat")
    monkeypatch.setattr(sc.shutil, "which", lambda name: None)
    monkeypatch.setattr(sc, "Path", lambda p: tmp_path / "missing")
    with pytest.raises(ValueError, match="netstat not found"):
        sc.LivePlatform("macos", pids={"forge": 500}).listening(
            "forge", process=proc, system=system
        )
    # Windows starts no shell script: there the stand-in is a batch file.
    name, script = ("netstat", "#!/bin/sh\nexit 2\n")
    if os.name == "nt":
        name, script = ("netstat.cmd", "@exit /b 2\n")
    failing = tmp_path / name
    failing.write_text(script)
    failing.chmod(0o755)
    monkeypatch.setattr(sc.shutil, "which", lambda name: str(failing))
    with pytest.raises(ValueError, match="netstat exited 2"):
        sc.LivePlatform("macos", pids={"forge": 500}).listening(
            "forge", process=proc, system=system
        )


def test_stand_in_scan_uses_sockets_without_procfs(node, monkeypatch):
    from pathlib import Path

    def unavailable(*args):
        raise AssertionError("procfs is unavailable")

    monkeypatch.setattr(Path, "iterdir", unavailable)
    assert len(node.listening()) == len(sc.SIDECARS)


@pytest.mark.parametrize("running", [False, True])
def test_production_allowance_and_status_with_external_services_faked(monkeypatch, running):
    from dreamference.chat.sidecar_network import SidecarNetwork
    from dreamference.forge import forge_service as forge

    adapter = sc.LivePlatform("linux")
    # Status is the Linux container report; macOS reports launchd daemons (test_mac_sidecars.py).
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(forge.ForgeSettings, "role", lambda: "primary")
    monkeypatch.setattr(forge.ForgeContainer, "host_running", lambda: running)
    monkeypatch.setattr(speech_sidecar.SpeechSidecar, "state", lambda: "running" if running else "")
    monkeypatch.setattr(SidecarNetwork, "network_mode", lambda _: "sidecars")
    cap = forge.MEMORY_CAP_GIB * forge.GIB_IN_GB
    assert adapter.service_allowance() == ({"the forge, ragon-forge": cap} if running else {})
    assert ("running" if running else "absent") in adapter.speech_status()


@pytest.mark.parametrize("known", [True, False])
def test_the_live_budget_is_read_in_the_nodes_own_home(tmp_path, monkeypatch, known):
    from dreamference.forge import forge_service as forge

    monkeypatch.setattr(forge.ForgeContainer, "host_running", lambda: True)
    home = tmp_path / "node"
    state = home / ".config" / "dreamference" / "forge" / "state.json"
    state.parent.mkdir(parents=True)
    state.write_text(json.dumps({"role": "record"} if known else {}), encoding="utf-8")
    cap = forge.MEMORY_CAP_GIB * forge.GIB_IN_GB
    expected = {"the forge, ragon-forge": cap} if known else {}
    assert sc.LivePlatform("linux", home=home).service_allowance() == expected


@pytest.mark.parametrize("value", [None, "", "0", "1"])
def test_only_the_switch_says_that_the_run_is_on_the_node(monkeypatch, value):
    monkeypatch.setenv("RAGON_SIDECAR_LIVE", "linux")
    monkeypatch.delenv("RAGON_SIDECAR_ON_NODE", raising=False)
    if value is not None:
        monkeypatch.setenv("RAGON_SIDECAR_ON_NODE", value)
    assert sc.on_node() is (value == "1")


def test_a_run_through_forwarded_ports_does_not_judge_this_machines_budget():
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RAGON_SIDECAR", "PYTEST_"))}
    name = "test_live_production_status_and_budget"
    done = subprocess.run(
        [
            *(sys.executable, "-m", "pytest", f"{__file__}::{name}"),
            *("-q", "-rs", "-n0", "-p", "no:cacheprovider"),
        ],
        env={**env, "RAGON_SIDECAR_LIVE": "linux"},
        capture_output=True,
        text=True,
        check=False,
        timeout=120,
    )
    assert "1 skipped" in done.stdout and "RAGON_SIDECAR_ON_NODE=1" in done.stdout, done.stdout


@pytest.mark.skipif(not LIVE, reason="requires installed sidecars on a gate node")
@pytest.mark.skipif(
    not sc.on_node(), reason="reads this machine's home and Docker: needs RAGON_SIDECAR_ON_NODE=1"
)
def test_live_production_status_and_budget():
    adapter = sc.LivePlatform(LIVE, home=REAL_HOME)
    assert "running" in adapter.speech_status().lower()
    if LIVE == "linux":
        assert adapter.service_allowance()["the forge, ragon-forge"] > 0


def test_a_process_that_cannot_be_read_does_not_stop_the_scan_of_port_proxies():
    """Bug #2550: a process that ends under a command-line read raises OSError out of `process_iter`."""
    import psutil

    words = [
        "docker-proxy",
        "-host-ip",
        "127.0.0.1",
        "-host-port",
        "7000",
        "-proto",
        "tcp",
        "-container-ip",
        "172.17.0.2",
        "-container-port",
        "7000",
    ]

    class Process:
        def __init__(self, pid):
            self.pid = pid

        def as_dict(self, attrs, ad_value=None):
            if self.pid == 2:
                raise OSError(0, "sysctl(KERN_PROCARGS2) -> errno 0")
            return {"name": "docker-proxy", "cmdline": words}

    def process_iter(attrs):
        for pid in (1, 2, 3):
            yield Process(pid) if pid != 2 else (_ for _ in ()).throw(OSError(0, "sysctl"))

    system = SimpleNamespace(
        pids=lambda: [1, 2, 3], Process=Process, process_iter=process_iter, Error=psutil.Error
    )
    proxies, unread = sc.LivePlatform._port_proxies(system)
    assert sorted(proxies) == [1, 3]
    assert not unread


def _run_night(tmp_path, questions, responses, *, offline=None):
    from pathlib import Path
    from urllib.parse import quote

    from test_real_services import plan, serve

    if os.name == "nt":
        pytest.skip("the nightly receipt uses a POSIX writer lock")
    output = tmp_path / "real-services.json"
    product = {path: reply for path, reply in responses.items() if not path.startswith("/plain-")}
    direct = {path: reply for path, reply in responses.items() if path.startswith("/plain-")}
    with serve(product) as base, serve(direct) as plain:
        source = plan(tmp_path, base, *(name for name, _ in questions))
        config = json.loads(source.read_text())
        for question, (_, engines) in zip(config["questions"], questions, strict=True):
            if engines:
                question["engines"] = [
                    {
                        "engine": engine,
                        "url": f"{base}/{question['question']}-{quote(engine)}?key=secret-fixture"
                        if offline is None or engine != "alpha"
                        else offline,
                        "plain_url": offline
                        if offline is not None and f"/plain-{engine}" not in direct
                        else f"{plain}/plain-{quote(engine)}",
                    }
                    for engine in engines
                ]
                question["url"] = question["engines"][0]["url"]
        source.write_text(json.dumps(config))
        root = Path(__file__).resolve().parents[1]
        runner = os.environ.get("F4_RUNNER", "tests/sidecar_conformance.py")
        completed = subprocess.run(
            [sys.executable, str(root / runner), "--plan", str(source), "--output", str(output)],
            capture_output=True,
            timeout=15,
            env={**os.environ, "NO_PROXY": sc.LOOPBACK, "no_proxy": sc.LOOPBACK},
        )
    raw = output.read_text() if output.exists() else ""
    assert "secret-" not in raw and base not in raw and plain not in raw
    assert b"secret-" not in completed.stderr + completed.stdout
    return completed.returncode, json.loads(raw) if raw else {}


@pytest.mark.parametrize(
    ("status", "cause"),
    [
        (403, "engine refusal"),
        (429, "HTTP 429"),
        (502, "HTTP 502"),
        (503, "HTTP 503"),
        (504, "HTTP 504"),
    ],
)
def test_one_refusing_engine_skips_only_its_cases(tmp_path, status, cause):
    from test_real_services import reply

    refused = reply(
        status,
        b'{"unresponsive_engines":[["alpha","access denied secret-answer"]]}',
        **{"Retry-After": "0"},
    )
    asked = []

    def must_skip():
        asked.append("skipped")
        return reply()()

    def first():
        asked.append("first")
        return refused()

    result, receipt = _run_night(
        tmp_path,
        [
            ("first", ["alpha"]),
            ("later", ["alpha"]),
            ("shared", ["alpha", "beta"]),
            ("independent", ["beta"]),
            ("legacy", []),
        ],
        {
            "/first-alpha?key=secret-fixture": first,
            "/plain-alpha": refused,
            "/later-alpha?key=secret-fixture": must_skip,
            "/shared-alpha?key=secret-fixture": must_skip,
            "/shared-beta?key=secret-fixture": reply(),
            "/independent-beta?key=secret-fixture": reply(),
            "/legacy?key=secret-fixture": reply(),
        },
    )
    assert asked == ["first"] * (1 if status == 403 else 4), "the night contacted a refused engine"
    assert result == 1 and receipt["result"] == "outage"
    skipped = receipt["skipped"]
    assert [(row["question"], row["engine"], row["cause"]) for row in skipped] == [
        ("first", "alpha", cause),
        ("later", "alpha", cause),
    ]
    assert all(receipt["start"] <= row["time"] <= receipt["end"] for row in skipped)
    assert {
        (row["question"], row.get("engine"))
        for row in receipt["requests"]
        if row["kind"] == "right answer"
    } == {("shared", "beta"), ("independent", "beta"), ("legacy", None)}


def test_night_names_every_engine_when_a_kind_has_no_answer(tmp_path):
    from test_real_services import reply

    alpha = reply(403, b'{"unresponsive_engines":[["alpha","captcha"]]}')
    beta = reply(403, b'{"unresponsive_engines":[["beta","too many requests"]]}')
    result, receipt = _run_night(
        tmp_path,
        [("both", ["alpha", "beta"])],
        {
            "/both-alpha?key=secret-fixture": alpha,
            "/both-beta?key=secret-fixture": beta,
            "/plain-alpha": alpha,
            "/plain-beta": beta,
        },
    )
    assert result == 1 and receipt["result"] == "outage"
    assert [
        (row["service"], row["question"], row["engine"]) for row in receipt.get("skipped", [])
    ] == [
        ("search", "both", "alpha"),
        ("search", "both", "beta"),
    ], "the night did not name both unavailable alternatives"


@pytest.mark.parametrize(
    ("status", "body", "plain_status", "kind"),
    [
        (401, b'{"value":7}', 200, "unknown"),
        (403, b'{"value":7}', 200, "unknown"),
        (403, b'{"unresponsive_engines":[["alpha","access denied"]]}', 200, "unknown"),
        (403, b'{"unresponsive_engines":[["other","access denied"]]}', 403, "unknown"),
        (200, b'{"value":"secret-answer","results":[{}]}', 200, "wrong answer"),
    ],
)
def test_night_keeps_unconfirmed_and_wrong_answers_red(tmp_path, status, body, plain_status, kind):
    from test_real_services import reply

    result, receipt = _run_night(
        tmp_path,
        [("bad", ["alpha", "beta"]), ("next", ["alpha"])],
        {
            "/bad-alpha?key=secret-fixture": reply(status, body),
            "/plain-alpha": reply(plain_status),
            "/bad-beta?key=secret-fixture": reply(),
            "/next-alpha?key=secret-fixture": reply(),
        },
    )
    assert result == 1 and receipt["result"] == "wrong answer"
    assert receipt.get("skipped") == []
    assert [(row["question"], row.get("engine"), row["kind"]) for row in receipt["requests"]] == [
        ("bad", "alpha", kind),
        ("next", "alpha", "right answer"),
    ]


def test_recorded_search_still_requires_an_answer(monkeypatch):
    from test_real_services import reply, serve

    case = next(
        case for sidecar, case in CASES if sidecar == "search" and case["name"] == "client general"
    )
    monkeypatch.setenv(sc.SEARCH_SETTING, sc.RECORDED_SEARCH)
    missing = reply(200, b'{"results":[],"unresponsive_engines":[["alpha","captcha"]]}')
    with (
        serve({case["path"]: missing}) as base,
        pytest.raises(AssertionError, match="recorded engines did not answer"),
    ):
        sc.recorded_search_request(base, "search", case, {})


def test_night_records_the_healthy_alternative(tmp_path):
    from test_real_services import reply

    refused = reply(403, b'{"unresponsive_engines":[["alpha search","captcha"]]}')
    result, receipt = _run_night(
        tmp_path,
        [("shared", ["alpha search", "beta"])],
        {
            "/shared-alpha%20search?key=secret-fixture": refused,
            "/plain-alpha%20search": refused,
            "/shared-beta?key=secret-fixture": reply(),
        },
    )
    assert result == 0 and receipt["result"] == "right answer"
    assert receipt["skipped"] == []
    assert [(row["engine"], row["kind"]) for row in receipt["requests"]] == [
        ("alpha search", "outage"),
        ("beta", "right answer"),
    ]


@pytest.mark.parametrize("plain_works", [False, True])
def test_night_connection_refused_needs_a_failed_plain_probe(tmp_path, plain_works):
    from test_real_services import reply

    responses = {"/next-beta?key=secret-fixture": reply()}
    if plain_works:
        responses["/plain-alpha"] = reply()
    with socket.socket() as bound:
        bound.bind((sc.LOOPBACK, 0))
        url = f"http://{sc.LOOPBACK}:{bound.getsockname()[1]}"
        result, receipt = _run_night(
            tmp_path,
            [("closed", ["alpha"]), ("next", ["beta"])],
            responses,
            offline=url,
        )
    assert result == 1
    assert receipt["result"] == ("wrong answer" if plain_works else "outage")
    assert [row["cause"] for row in receipt["skipped"]] == (
        [] if plain_works else ["connection refused"]
    )
    assert receipt["requests"][-1]["kind"] == "right answer"


@pytest.mark.skipif(os.name == "nt", reason="the nightly receipt uses a POSIX writer lock")
@pytest.mark.parametrize(
    ("error", "cause"),
    [
        (socket.gaierror(socket.EAI_NONAME, "secret-answer"), "no name"),
        (TimeoutError("secret-answer"), "timeout"),
    ],
)
@pytest.mark.parametrize("plain_works", [False, True])
def test_night_connection_name_and_timeout_are_corroborated(tmp_path, error, cause, plain_works):
    from test_real_services import plan

    source = plan(tmp_path, "http://service.invalid", "lookup")
    config = json.loads(source.read_text())
    product = config["questions"][0]["url"]
    direct = "http://engine.invalid/plain"
    config["questions"][0]["engines"] = [{"engine": "alpha", "url": product, "plain_url": direct}]
    source.write_text(json.dumps(config))
    calls = []

    def send(url, *_args):
        calls.append(url)
        if url == direct and plain_works:
            return 200, "", b'{"value":7}'
        raise error

    output = tmp_path / "receipt.json"
    if os.environ.get("F4_RUNNER") == "scripts/real_services.py":
        from scripts import real_services as night

        run = night.run
    else:
        run = sc.run_night_search
    assert run(source, output, send=send) == ("wrong answer" if plain_works else "outage")
    receipt = output.read_text()
    assert "secret-" not in receipt
    assert [row["cause"] for row in json.loads(receipt).get("skipped", [])] == (
        [] if plain_works else [cause]
    )
    assert calls == [product, direct]


@pytest.mark.skipif(os.name == "nt", reason="the nightly receipt uses a POSIX writer lock")
def test_night_interrupted_receipt_can_be_restarted(tmp_path, monkeypatch):
    from pathlib import Path

    import test_real_services as fixture

    monkeypatch.setenv("no_proxy", sc.LOOPBACK)
    monkeypatch.setenv("NO_PROXY", sc.LOOPBACK)
    if os.environ.get("F4_RUNNER") != "scripts/real_services.py":
        monkeypatch.setattr(fixture, "SCRIPT", Path(sc.__file__))
    fixture.test_interrupted_night_and_competing_writer(tmp_path)


@pytest.mark.parametrize(
    ("value", "plain_status", "result"),
    [(7, 503, "outage"), (7, 200, "wrong answer"), ("blocked", 503, "wrong answer")],
)
def test_night_refusal_in_a_success_answer_still_checks_the_fields(
    tmp_path, value, plain_status, result
):
    from test_real_services import reply

    body = {"value": value, "results": [], "unresponsive_engines": [["alpha", "captcha"]]}
    status, receipt = _run_night(
        tmp_path,
        [("lookup", ["alpha"])],
        {
            "/lookup-alpha?key=secret-fixture": reply(200, json.dumps(body).encode()),
            "/plain-alpha": reply(plain_status),
        },
    )
    assert status == 1 and receipt["result"] == result
    assert len(receipt["skipped"]) == (1 if result == "outage" else 0)


@pytest.mark.skipif(os.name == "nt", reason="the nightly receipt uses a POSIX writer lock")
def test_night_plan_without_a_plain_address_asks_nothing_and_stays_unknown(tmp_path):
    from test_real_services import plan

    source = plan(tmp_path, "http://service.invalid", "lookup")
    config = json.loads(source.read_text())
    question = config["questions"][0]
    question["engines"] = [{"engine": "alpha", "url": question["url"]}]
    source.write_text(json.dumps(config))
    output = tmp_path / "receipt.json"
    with pytest.raises(KeyError):
        sc.run_night_search(source, output, send=lambda *_: pytest.fail("a request was sent"))
    assert json.loads(output.read_text())["result"] == "unknown"


@pytest.mark.parametrize(
    ("status", "body", "plain", "plain_body"),
    [
        (200, {"value": 7, "unresponsive_engines": [["other", "captcha"]]}, 503, None),
        (403, {"value": 7}, 503, None),
        (401, {"value": 7}, 503, None),
        (
            403,
            {"unresponsive_engines": [["alpha", "captcha"]]},
            200,
            {"results": [{}], "unresponsive_engines": [["alpha", "captcha"]]},
        ),
    ],
)
def test_night_unexplained_refusals_stay_unknown(tmp_path, status, body, plain, plain_body):
    from test_real_services import reply

    direct = reply(plain, json.dumps(plain_body).encode()) if plain_body else reply(plain)
    code, receipt = _run_night(
        tmp_path,
        [("lookup", ["alpha"])],
        {
            "/lookup-alpha?key=secret-fixture": reply(status, json.dumps(body).encode()),
            "/plain-alpha": direct,
        },
    )
    assert code == 1 and receipt["result"] == "wrong answer"
    assert receipt["skipped"] == []
    assert [row["kind"] for row in receipt["requests"]] == ["unknown"]


@pytest.mark.skipif(os.name == "nt", reason="the nightly receipt uses a POSIX writer lock")
def test_night_with_a_clock_set_back_is_not_green(tmp_path):
    from test_real_services import plan

    source = plan(tmp_path, "http://service.invalid", "lookup")
    times = iter([100.0, 100.0, 100.0, 50.0])
    answer = (200, "", b'{"value":7}')
    output = tmp_path / "receipt.json"
    result = sc.run_night_search(source, output, clock=lambda: next(times), send=lambda *_: answer)
    assert result == "wrong answer"
