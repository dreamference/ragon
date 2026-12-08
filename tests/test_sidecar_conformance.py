"""The sidecar conformance suite (NODE_SIDECARS SC11).

C1 same interface, C2 loopback only,
C3 bounded memory, C4 a failed sidecar leaves the node ready, C5 models on first use.

Every check runs against a platform adapter. The stand-in node always runs (Linux, no docker);
`RAGON_SIDECAR_LIVE=<windows|macos|linux>` adds the live box's real loopback ports for the gate
rows (SC13, SC14). Nothing here touches a container, the network or an account.
"""

import os
import socket

import pytest
import sidecar_conformance as sc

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
    status, body = sc.request(platform.base(sidecar), case)
    assert status == case["status"]
    assert sc.shape_errors(body, case["shape"]) == []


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
    wide = sc.StandInPlatform(bind="0.0.0.0")
    wide.start()
    try:
        assert len(sc.non_loopback(wide.listening())) == len(sc.SIDECARS)
    finally:
        wide.stop()


def test_c2_the_scan_sees_a_plain_extra_listener(node):
    extra = socket.socket()
    extra.bind(("0.0.0.0", 0))
    extra.listen()
    try:
        port = extra.getsockname()[1]
        assert sc.non_loopback(sc.listening_here()) == [("0.0.0.0", port)]
        assert sc.non_loopback(sc.listening_here(), declared={port}) == []
    finally:
        extra.close()


def test_c2_live_node_listens_on_loopback_only_bar_declared_ports():
    if not LIVE:
        pytest.skip("RAGON_SIDECAR_LIVE not set: runs on each new platform's gate box")
    live = sc.LivePlatform(LIVE)
    ours = {s["port"] for s in DATA["sidecars"].values()} | {
        p for s in DATA["sidecars"].values() for p in s.get("extra_ports", [])
    }
    bad = [
        (a, p)
        for a, p in live.listening()
        if p in ours and a not in (sc.LOOPBACK, "::1") and p not in {SSH_PORT, HTTP_PORT}
    ]
    assert bad == []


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
