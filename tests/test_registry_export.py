"""The Metal recipe export: round trip against the committed fixture the Rust reader tests."""

import json

from dreamference.hardware.metal_recipes import MetalRecipes
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry


def test_the_fixture_is_the_export():
    assert MetalRecipes.fixture_path().read_text() == MetalRecipes.export_json()


def test_the_export_round_trips_through_json():
    exported = MetalRecipes.export()
    assert json.loads(MetalRecipes.export_json()) == exported
    assert exported["model"] in ModelMatrixRegistry.MATRIX
    assert exported["weights_sha256"] is None


def test_recipes_by_memory_size():
    assert MetalRecipes.recipe_for(16) is None
    assert MetalRecipes.recipe_for(64)["max_context"] == 131072
    gate = MetalRecipes.recipe_for(128)
    assert (gate.get("sessions"), gate.get("batch"), gate["max_context"]) == (None, None, 262144)
    assert gate["memory_gb"] == MetalRecipes.export()["gate_memory_gb"]
    assert all(r["sparse_head_dir"] for r in MetalRecipes.export()["recipes"])


def test_the_big_mac_tiers_leave_the_session_count_to_the_engine():
    # An explicit count is refused at idle when it does not fit beside the host reserve (4 x 262,144 on
    # a 128 GB Mac); without one ragon-serve starts what fits and says so. Smaller tiers keep two.
    by_size = {r["memory_gb"]: r for r in MetalRecipes.export()["recipes"]}
    for size in (128, 256):
        assert "sessions" not in by_size[size] and "batch" not in by_size[size]
    assert all(by_size[size]["sessions"] == 2 for size in (36, 48, 64))
