"""`ragon-admin adapter remove`: the running gate refuses a removed adapter at the next request.

The command, the installed set, the hub cache, the published list and the gate are the real ones;
only the engine behind the gate is a stand-in. The gate is never restarted or told: it has to read
the withdrawal from its list.
"""

import argparse
import json
import urllib.error

import pytest
from test_adapter_serving import BASE, Engine, call, gate, install  # noqa: F401 - fixture

from dreamference.cli.adapter_command import AdapterCommand
from dreamference.hardware.adapter_installer import AdapterInstaller
from dreamference.hardware.adapter_store import AdapterStore
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.adapter_serving import AdapterServing


@pytest.fixture
def port(gate, monkeypatch):  # noqa: F811 - the imported fixture
    """The live gate's port, serving the installed adapters rust and cpp from its published list."""
    monkeypatch.setattr(model_gate, "GATE_DIR", gate["state"])
    # The gate runs in this process, not in its container: the hub is where it is on the host.
    hub = ModelDownloader.get_hf_cache_dir()
    monkeypatch.setattr(ModelDownloader, "CONTAINER_HF_HUB_DIR", str(hub))
    # The hub's cache deletes a snapshot by its commit alone, so each adapter has its own.
    adapters = [install("rust", commit="3" * 40), install("cpp", commit="4" * 40)]
    AdapterServing.publish(BASE, adapters, {"max_loaded_loras": 2})
    return gate["port"]


def remove(name):
    root = argparse.ArgumentParser()
    AdapterCommand.add_parser(root.add_subparsers(dest="command"))
    return AdapterCommand._remove(root.parse_args(["adapter", "remove", name]), None)


def ask(port, name):
    return call(port, "/v1/responses", {"model": f"{BASE}+{name}", "input": "hi"})


def served(name):
    return f'data: {{"model":"{BASE}+{name}"}}\n\n'.encode()


def generations():
    return [entry for entry in Engine.seen if entry[1] == "/v1/responses"]


def test_a_session_using_a_removed_adapter_is_refused_at_its_next_request(port):
    folder = AdapterInstaller.folder_of(AdapterStore.get("rust"))
    assert ask(port, "rust") == served("rust")
    assert remove("rust") == 0
    with pytest.raises(urllib.error.HTTPError) as refused:
        ask(port, "rust")
    assert refused.value.code == 404
    assert json.load(refused.value)["error"]["code"] == "adapter_not_installed"
    # Refused, never answered by the base or by the copy the engine still holds.
    assert len(generations()) == 1
    assert AdapterStore.get("rust") is None and not folder.exists()
    assert ask(port, "cpp") == served("cpp")


def test_removing_a_name_that_is_not_installed_fails_and_withdraws_nothing(port):
    # On the gate's list but no longer installed: a failed remove must leave the list alone.
    AdapterStore.drop("rust")
    assert remove("rust") == 1
    assert ask(port, "rust") == served("rust")
