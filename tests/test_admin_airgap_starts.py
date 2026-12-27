"""An air-gapped node refuses what starts a container or a download that goes online (#2332)."""

import json
import re
import subprocess
import sys
from pathlib import Path
from unittest.mock import Mock

import pytest

from dreamference.admin import catalogue
from dreamference.admin.availability import AIRGAPPED, AdminAvailability
from dreamference.admin.runner import AdminRunner
from dreamference.chat.google_service import GoogleService
from dreamference.chat.image_search_sidecar import ImageSearchSidecar
from dreamference.chat.matrix_homeserver import MatrixHomeserver
from dreamference.chat.speech_sidecar import SpeechSidecar
from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
from dreamference.node.node_identity import NodeIdentity

ACTIONS = catalogue.load_catalogue()["actions"]
# The last word of an action that starts, installs, fetches or runs something.
STARTING_WORDS = frozenset(
    {
        "add", "build", "download", "enable", "eval", "init", "inspect", "install", "move", "on",
        "push", "restart", "run", "setup", "smoke", "start", "sync-model",
        "test", "train", "upgrade", "verify",
    }
)  # fmt: skip
ONLINE = {
    "images.start": {"noSiglip": False},
    "voice.start": {},
    "signal.start": {},
    "codex.test": {},
    "swe-bench.run": {},
    "swe-bench.smoke": {},
    "swe-bench.eval": {"run": "run-a"},
}
# Every other starting or long action that is not marked `network`, and why an air-gapped node may
# run it. A new one goes online (mark it in ragon-rs/web/policy.json) or gets its reason here.
_MISSING = "an offline node needs it; it fetches only what the node does not have yet (#2337)"
_LAN = "talks to the cluster's own machines only"
_LOCAL = "works on this machine only"
_GUARDED = "asks for the air-gap level itself before anything leaves"
ALLOWED_OFFLINE = {
    "server.start": _MISSING,
    "node.enable": _MISSING,
    "host.setup": _MISSING,
    "init": _MISSING,
    "forge.on": _MISSING,
    "forge.move": _LAN,
    "forge.promote": _LAN,
    "node.start": _LAN,
    "node.stop": _LAN,
    "node.add": _LAN,
    "node.remove": _LAN,
    "node.reboot": _LAN,
    "node.shutdown": _LAN,
    "node.fetch": _LAN,
    "node.sync-model": _LAN,
    "node.power-cycle": _LAN,
    "node.primary": _LAN,
    "node.migrate": _LAN,
    "node.drain": _LAN,
    "node.undrain": _LAN,
    "node.upgrade": _LAN,
    "fleet.import": _LAN,
    "backup.now": _LAN,
    "chat.start": _GUARDED,
    "services.restart": _GUARDED,
    "update.restart": _GUARDED,
    "night.run": _GUARDED,
    "night.enable": _LOCAL,
    "night.every.add": _LOCAL,
    "adapter.train": _GUARDED,
    "node.sso.test": _GUARDED,
    "node.sso.recheck.on": _GUARDED,
    "fleet.run": "takes the network mark of the action it runs",
    "matrix.push": _GUARDED,
    "server.stop": _LOCAL,
    "server.remove": _LOCAL,
    "clear.model-cache": _LOCAL,
    "clear.tensorize-cache": _LOCAL,
    "node.disable": _LOCAL,
    "remote.remove": _LOCAL,
    "signal.remove": _LOCAL,
    "matrix.remove": _LOCAL,
    "host.root-helper.install": _LOCAL,
    "forge.off": _LOCAL,
    "forge.backup": _LOCAL,
    "forge.restore": _LOCAL,
    "audit.egress": _LOCAL,
    "codex.start": _LOCAL,
    "swe-bench.clean": _LOCAL,
    "adapter.verify": _LOCAL,
    "index": _LOCAL,
    "maintenance.on": _LOCAL,
    "backup.restore": _LOCAL,
    "storage.clean": _LOCAL,
    "diag.bundle": _LOCAL,
    "main-model.inspect": "asks the running server; its one look at the model hub is #2340",
}


def _air_gap(monkeypatch, level):
    monkeypatch.setenv("DREAMFERENCE_RAGON_AIRGAPPED", level)


def _images_start(monkeypatch, *options):
    """`ragon-admin images start` through the real parser; its exit code and the start's double."""
    start = Mock(return_value=True)
    monkeypatch.setattr(ImageSearchSidecar, "start", start)
    monkeypatch.setattr(sys, "argv", ["ragon-admin", "images", "start", *options])
    with pytest.raises(SystemExit) as stopped:
        DreamferenceCLIController.run_cli()
    return stopped.value.code, start


@pytest.mark.parametrize("action", ONLINE)
def test_an_air_gapped_node_refuses_an_action_that_starts_something_online(action, monkeypatch):
    called = Mock()
    monkeypatch.setattr(AdminRunner, "_call_command", called)
    # An unresolved list is no refusal of the air gap: only the rule under test may answer.
    section = catalogue.load_catalogue()
    answer = AdminRunner._blocked(action, ONLINE[action], section, "linux", airgapped=True)
    if AdminRunner.source_answer(action) is None:
        assert answer is not None and answer.get("refused") == "airgapped", answer
    facts = AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=True)
    if ACTIONS[action]["root"] == "none":
        assert AdminAvailability.row(action, facts)["state"] == AIRGAPPED
    assert ACTIONS[action]["network"] is True
    called.assert_not_called()


@pytest.mark.parametrize("no_siglip", [False, True])
def test_admin_refuses_image_search_on_an_air_gapped_node_and_starts_it_otherwise(
    no_siglip, monkeypatch
):
    monkeypatch.setattr(AdminRunner, "_call_command", called := Mock())
    request = {"action": "images.start", "inputs": {"noSiglip": no_siglip}}
    _air_gap(monkeypatch, "on")
    refused = AdminRunner.run(request, platform="linux")
    assert refused["refused"] == "airgapped"
    assert "air-gapped" in json.dumps(refused)
    called.assert_not_called()
    _air_gap(monkeypatch, "off")
    assert AdminRunner.run(request, platform="linux")["ok"] is True
    called.assert_called_once()


@pytest.mark.parametrize("options", [(), ("--no-siglip",)])
def test_the_command_refuses_image_search_on_an_air_gapped_node(options, monkeypatch, capsys):
    _air_gap(monkeypatch, "on")
    code, start = _images_start(monkeypatch, *options)
    assert code == 1
    start.assert_not_called()
    said = capsys.readouterr().out
    assert "air-gapped" in said and "ragon airgapped default off" in said


def test_the_command_refuses_image_search_when_the_level_cannot_be_read(monkeypatch):
    from dreamference.config.airgapped_resolver import AirgappedResolver

    monkeypatch.setattr(AirgappedResolver, "binary", classmethod(lambda cls: "/nonexistent/ragon"))
    code, start = _images_start(monkeypatch)
    assert code == 1
    start.assert_not_called()


def test_the_command_starts_image_search_with_the_air_gap_off(monkeypatch):
    _air_gap(monkeypatch, "off")
    code, start = _images_start(monkeypatch)
    assert code == 0
    start.assert_called_once()


@pytest.mark.parametrize(("level", "starts"), [("on", 0), ("off", 1)])
def test_a_model_start_creates_no_online_sidecar_on_an_air_gapped_node(
    level, starts, monkeypatch, capsys
):
    _air_gap(monkeypatch, level)
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "abcdefgh"))
    doubles = []
    for sidecar in (GoogleService, ImageSearchSidecar, SpeechSidecar):
        doubles.append(Mock(return_value=True))
        monkeypatch.setattr(sidecar, "ensure_on_node", doubles[-1])
    monkeypatch.setattr(ImageSearchSidecar, "renew_siglip", Mock(return_value=None))
    DreamferenceCLIController._ensure_node_sidecars(Mock(vllm_host="http://127.0.0.1:1"), "m")
    assert [double.call_count for double in doubles] == [starts] * 3
    assert ("air-gapped" in capsys.readouterr().out) is (level == "on")


@pytest.mark.parametrize(
    ("renewed", "said"),
    [
        (None, ""),
        (True, "no longer sends usage statistics"),
        (False, "could not be removed"),
        (subprocess.TimeoutExpired("docker", 30), "timed out"),
    ],
)
def test_a_model_start_still_replaces_a_reporting_siglip_on_an_air_gapped_node(
    renewed, said, monkeypatch, capsys
):
    """It is made anew from the image it ran, without a download (#2279), so no level forbids it."""
    _air_gap(monkeypatch, "on")
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: "abcdefgh"))
    monkeypatch.setattr(ImageSearchSidecar, "problem", "could not be removed")
    monkeypatch.setattr(ImageSearchSidecar, "renew_siglip", renew := Mock(side_effect=[renewed]))
    DreamferenceCLIController._ensure_node_sidecars(Mock(vllm_host="http://127.0.0.1:1"), "m")
    renew.assert_called_once_with()
    out = capsys.readouterr().out
    assert said in out
    assert ("could not be removed" in out) is (renewed is False)


@pytest.mark.parametrize(
    ("level", "on", "code"), [("on", True, 1), ("on", False, 0), ("off", True, 0)]
)
def test_matrix_push_is_not_switched_on_on_an_air_gapped_node(level, on, code, monkeypatch, capsys):
    _air_gap(monkeypatch, level)
    monkeypatch.setattr(MatrixHomeserver, "_load", Mock(return_value={"push": not on}))
    for name in ("_save", "_run"):
        monkeypatch.setattr(MatrixHomeserver, name, Mock())
    monkeypatch.setattr(MatrixHomeserver, "start", start := Mock(return_value=0))
    assert MatrixHomeserver.set_push(on) == code
    assert start.call_count == (code == 0)
    assert MatrixHomeserver._save.call_count == (code == 0)
    assert ("air-gapped" in capsys.readouterr().out) is (code == 1)


def test_every_action_that_starts_or_fetches_is_marked_or_has_a_reason():
    starting = {
        name
        for name, entry in ACTIONS.items()
        if not entry["network"]
        and "planned" not in entry
        and (entry["long"] or name.rpartition(".")[2] in STARTING_WORDS)
    }
    assert starting - set(ALLOWED_OFFLINE) == set(), "mark `network` true, or give the reason"
    assert set(ALLOWED_OFFLINE) - starting == set(), "no longer needed here"


def test_an_air_gapped_node_may_still_start_its_model():
    facts = AdminAvailability.NodeFacts(platform="linux", has_source=True, airgapped=True)
    assert AdminAvailability.row("server.start", facts)["state"] != AIRGAPPED
    section = catalogue.load_catalogue()
    answer = AdminRunner._blocked("server.start", {}, section, "linux", airgapped=True)
    assert answer is None


def test_the_sidecars_page_disables_what_the_catalogue_marks():
    page = Path(__file__).resolve().parents[1] / "desktop/ui/src/admin/pages/sidecars/sidecars.ts"
    lists = {
        name: set(re.findall(r'"([a-z.]+)"', body))
        for name, body in re.findall(
            r"const (\w+_SIDECAR_ACTIONS)[^=]*= new Set\(\[(.*?)\]\)",
            page.read_text(encoding="utf-8"),
            re.DOTALL,
        )
    }
    marked = {name for name in lists["LONG_SIDECAR_ACTIONS"] if ACTIONS[name]["network"]}
    assert marked <= lists["NETWORK_SIDECAR_ACTIONS"]
    assert all(ACTIONS[name]["network"] for name in lists["NETWORK_SIDECAR_ACTIONS"])
