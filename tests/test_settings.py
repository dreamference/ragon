"""Unit tests for ``dreamference.node.group_endpoint.settings``."""

import json
import tomllib
from dataclasses import FrozenInstanceError, asdict

import pytest

from dreamference.node.group_endpoint.settings import (
    DEFAULT_GROUP,
    DEFAULT_QUEUE_WAIT_S,
    GROUPS,
    MAX_QUEUE_WAIT_S,
    PAIRED,
    GroupEndpointSettings,
)


def test_defaults_and_empty_configs():
    expected = GroupEndpointSettings(
        group=DEFAULT_GROUP,
        backends=(),
        endpoint_only=False,
        queue_wait_s=DEFAULT_QUEUE_WAIT_S,
    )
    assert GroupEndpointSettings() == expected
    assert not expected.endpoint_on
    assert GroupEndpointSettings.from_config(None) == expected
    assert GroupEndpointSettings.from_config({}) == expected
    assert GroupEndpointSettings.from_config({"node": {}}) == expected


def test_nested_node_table_takes_precedence():
    cfg = {"group": "out", "node": {"group": "hold-only", "backends": ["node-a"]}}
    parsed = GroupEndpointSettings.from_config(cfg)
    assert parsed.group == "hold-only"
    assert parsed.backends == ("node-a",)
    assert parsed.endpoint_on


def test_valid_groups_backends_and_boundaries():
    for group in GROUPS:
        parsed = GroupEndpointSettings.from_config({"group": group})
        assert parsed.group == group

    paired = GroupEndpointSettings.from_config({"backends": PAIRED})
    assert paired.backends == PAIRED
    assert paired.endpoint_on

    max_id = "n" + "a" * 63
    deduped = GroupEndpointSettings.from_config(
        {
            "backends": ["node-a", "node-b.1_2", "node-a", "a", max_id],
            "endpoint_only": True,
            "queue_wait_s": 0,
        }
    )
    assert deduped.backends == ("node-a", "node-b.1_2", "a", max_id)
    assert deduped.endpoint_only is True
    assert deduped.queue_wait_s == 0

    upper = GroupEndpointSettings.from_config({"queue_wait_s": MAX_QUEUE_WAIT_S})
    assert upper.queue_wait_s == MAX_QUEUE_WAIT_S


def test_frozen_settings_reject_mutation():
    settings = GroupEndpointSettings()
    with pytest.raises(FrozenInstanceError):
        settings.group = "out"


@pytest.mark.parametrize("bad_group", ["", "unknown", 1, None, True])
def test_invalid_group_rejected(bad_group):
    with pytest.raises(ValueError, match=r"\[node\] group"):
        GroupEndpointSettings.from_config({"group": bad_group})


@pytest.mark.parametrize("bad_backends", ["node-a", "", 42, None, {"node-a": 1}])
def test_invalid_backends_container_rejected(bad_backends):
    with pytest.raises(ValueError, match=r"\[node\] backends must be a list"):
        GroupEndpointSettings.from_config({"backends": bad_backends})


@pytest.mark.parametrize(
    "bad_id",
    ["", "-node-a", ".node-a", "_node-a", "node/a", "node a", "n" + "a" * 64, 7, None],
)
def test_invalid_backend_node_id_rejected(bad_id):
    with pytest.raises(ValueError, match=r"\[node\] backends holds a bad node id"):
        GroupEndpointSettings.from_config({"backends": ["node-a", bad_id]})


@pytest.mark.parametrize("bad_flag", [1, 0, "true", None, []])
def test_invalid_endpoint_only_rejected(bad_flag):
    with pytest.raises(ValueError, match=r"\[node\] endpoint_only"):
        GroupEndpointSettings.from_config({"endpoint_only": bad_flag})


@pytest.mark.parametrize(
    "bad_wait",
    [True, False, -1, MAX_QUEUE_WAIT_S + 1, 1.5, "60", None],
)
def test_invalid_queue_wait_rejected(bad_wait):
    with pytest.raises(ValueError, match=r"\[node\] queue_wait_s"):
        GroupEndpointSettings.from_config({"queue_wait_s": bad_wait})


def test_toml_loading_and_json_roundtrip(tmp_path):
    toml_file = tmp_path / "config.toml"
    toml_file.write_text(
        '[node]\ngroup = "hold-only"\nbackends = ["node-a", "node-b"]\n'
        "endpoint_only = true\nqueue_wait_s = 120\n",
        encoding="utf-8",
    )
    loaded = GroupEndpointSettings.from_config(tomllib.loads(toml_file.read_text(encoding="utf-8")))
    assert loaded == GroupEndpointSettings(
        group="hold-only",
        backends=("node-a", "node-b"),
        endpoint_only=True,
        queue_wait_s=120,
    )

    json_file = tmp_path / "settings.json"
    json_file.write_text(json.dumps({"node": asdict(loaded)}), encoding="utf-8")
    reloaded = GroupEndpointSettings.from_config(json.loads(json_file.read_text(encoding="utf-8")))
    assert reloaded == loaded
