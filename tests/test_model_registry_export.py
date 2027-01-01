"""The model registry export: round trip against the committed fixture the Rust reader tests."""

import json

import pytest

from dreamference.hardware.gpu_platform import PLATFORM_ENV, PLATFORM_GB10, PLATFORMS
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    ModelMatrixRegistry,
)
from dreamference.hardware.registry_export import SCHEMA_VERSION, RegistryExport

# The DGX Spark launch overrides carried alongside the shared defaults.
SPARK = {"kv_pages": False, "flat_sessions": 3, "flat_batch": 3}


def test_the_fixture_is_the_export():
    assert RegistryExport.fixture_path().read_text(encoding="utf-8") == RegistryExport.export_json()


def test_the_export_is_deterministic_and_round_trips():
    text = RegistryExport.export_json()
    assert text == RegistryExport.export_json()
    assert json.loads(text) == json.loads(json.dumps(RegistryExport.export()))
    assert json.loads(text)["schema_version"] == SCHEMA_VERSION


def test_the_default_recipe_and_hashes_are_the_registrys():
    exported = json.loads(RegistryExport.export_json())
    model = exported["model"]
    assert exported["default_model"] == DEFAULT_MODEL_ALIAS
    for engine, recipe in model["engines"].items():
        want = json.loads(
            json.dumps(ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, engine))
        )
        assert ModelMatrixRegistry.for_platform(recipe.copy()) == want
    assert model["default_engine"] == ModelMatrixRegistry.engines(DEFAULT_MODEL_ALIAS)[0]
    assert model["pinned_revision"] == ModelMatrixRegistry.pinned_revision(DEFAULT_MODEL_ALIAS)
    assert model["release_sources"]
    for repo, source in model["release_sources"].items():
        assert source == ModelMatrixRegistry.get_release_source(repo)


def test_the_export_includes_the_spark_launch_override():
    recipe = json.loads(RegistryExport.export_json())["model"]["engines"][ENGINE_RAGON]
    assert recipe.get("platform_overrides", {}).get(PLATFORM_GB10) == SPARK


@pytest.mark.parametrize("platform", PLATFORMS)
def test_the_export_keeps_the_shared_defaults_on_every_platform(monkeypatch, platform):
    monkeypatch.setenv(PLATFORM_ENV, platform)
    assert RegistryExport.fixture_path().read_text(encoding="utf-8") == RegistryExport.export_json()
    recipe = RegistryExport.export()["model"]["engines"][ENGINE_RAGON]
    assert (recipe["kv_pages"], recipe["flat_sessions"], recipe["flat_batch"]) == (True, 4, 4)
    assert (recipe["sessions"], recipe["batch"]) == (10, 8)
    assert "structured_output" not in recipe


def test_the_windows_nodes_model_folders_are_what_sync_model_sends():
    """The Windows node's model folders are the repositories the sender sends.

    `ragon-rs/vectors/model-sync-folders.json` is what the Windows node accepts from a copy (the
    Rust registry's `sync_folders`, tested against the same file): the repositories must be the
    sender's, and a pinned one at the revision the sender sends.
    """
    from pathlib import Path

    from dreamference.node.node_model_sync import NodeModelSync

    vector_path = (
        Path(__file__).resolve().parents[1] / "ragon-rs" / "vectors" / "model-sync-folders.json"
    )
    vector = json.loads(vector_path.read_text(encoding="utf-8"))
    folders = {f["repo"]: f["revision"] for f in vector["folders"]}
    assert set(folders) == set(NodeModelSync.repos(vector["model"]))
    for repo, revision in folders.items():
        assert ModelMatrixRegistry.pinned_revision(repo) in (None, revision), repo
