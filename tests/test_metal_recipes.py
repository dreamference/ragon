"""Tests for dreamference.hardware.metal_recipes.

Covers the public constants, the recipe table's shape, the JSON export and its fixture
round-trip, and the lookup/warning fallback branches.
"""

import json

from dreamference.hardware.metal_recipes import (
    METAL_GATE_MEMORY_GB,
    METAL_MODEL_KEY,
    METAL_SPARSE_HEAD_DIR,
    SMALL_MEMORY_BELOW_GB,
    SMALL_MEMORY_WARNING,
    MetalRecipes,
)


class TestMetalConstants:
    """The module's public constants."""

    def test_model_key_matches_registry_default(self) -> None:
        assert METAL_MODEL_KEY == "qwen3.8-27b-nvfp4-dflash2"

    def test_gate_memory_gb(self) -> None:
        assert METAL_GATE_MEMORY_GB == 128

    def test_sparse_head_dir(self) -> None:
        assert METAL_SPARSE_HEAD_DIR == "sparse-head"

    def test_small_memory_below_gb(self) -> None:
        assert SMALL_MEMORY_BELOW_GB == 36

    def test_small_memory_warning_text(self) -> None:
        assert "36 GB" in SMALL_MEMORY_WARNING
        assert isinstance(SMALL_MEMORY_WARNING, str) and len(SMALL_MEMORY_WARNING) > 0


class TestRecipeTable:
    """The recipe rows as exported."""

    def test_export_shape(self) -> None:
        export = MetalRecipes.export()
        assert export["version"] == 1
        assert export["model"] == METAL_MODEL_KEY
        assert export["weights_sha256"] is None
        assert export["gate_memory_gb"] == METAL_GATE_MEMORY_GB
        assert export["small_memory_below_gb"] == SMALL_MEMORY_BELOW_GB
        assert export["small_memory_warning"] == SMALL_MEMORY_WARNING
        assert isinstance(export["recipes"], list)

    def test_recipes_smallest_memory_first(self) -> None:
        memories = [row["memory_gb"] for row in MetalRecipes.export()["recipes"]]
        assert memories == [36, 48, 64, 128, 256]

    def test_rows_without_session_or_batch_fields(self) -> None:
        # The 64 GB and 128 GB rows carry no "sessions" or "batch" key.
        export = MetalRecipes.export()
        by_size = {row["memory_gb"]: row for row in export["recipes"]}
        for size in (64, 128):
            assert "sessions" not in by_size[size]
            assert "batch" not in by_size[size]

    def test_rows_with_sessions_field(self) -> None:
        export = MetalRecipes.export()
        by_size = {row["memory_gb"]: row for row in export["recipes"]}
        assert by_size[36]["sessions"] == 2
        assert by_size[48]["sessions"] == 2
        assert by_size[256]["sessions"] == 8

    def test_sparse_head_dir_added_to_every_recipe(self) -> None:
        for row in MetalRecipes.export()["recipes"]:
            assert row["sparse_head_dir"] == METAL_SPARSE_HEAD_DIR

    def test_vision_flags(self) -> None:
        export = MetalRecipes.export()
        by_size = {row["memory_gb"]: row for row in export["recipes"]}
        assert by_size[36]["vision"] is False
        for size in (48, 64, 128, 256):
            assert by_size[size]["vision"] is True

    def test_gpu_cap_is_under_memory(self) -> None:
        for row in MetalRecipes.export()["recipes"]:
            assert 0 < row["gpu_cap_gb"] < row["memory_gb"]


class TestExportJson:
    """The export's JSON text and its fixture round-trip."""

    def test_export_json_is_valid_json_with_trailing_newline(self) -> None:
        text = MetalRecipes.export_json()
        assert text.endswith("\n")
        assert json.loads(text) == MetalRecipes.export()

    def test_export_json_matches_committed_fixture(self) -> None:
        fixture = MetalRecipes.fixture_path()
        assert fixture.is_file()
        assert fixture.read_text(encoding="utf-8") == MetalRecipes.export_json()

    def test_fixture_path_layout(self) -> None:
        fixture = MetalRecipes.fixture_path()
        assert fixture.name == "metal-recipes.json"
        assert fixture.parent.name == "vectors"


class TestRecipeFor:
    """recipe_for: the largest listed size that fits, or None below 36 GB."""

    def test_exact_sizes_pick_their_row(self) -> None:
        for size in (36, 48, 64, 128, 256):
            assert MetalRecipes.recipe_for(size)["memory_gb"] == size

    def test_between_sizes_falls_to_largest_below(self) -> None:
        assert MetalRecipes.recipe_for(40)["memory_gb"] == 36
        assert MetalRecipes.recipe_for(63)["memory_gb"] == 48
        assert MetalRecipes.recipe_for(127)["memory_gb"] == 64
        assert MetalRecipes.recipe_for(255)["memory_gb"] == 128

    def test_above_largest_size_keeps_largest(self) -> None:
        assert MetalRecipes.recipe_for(512)["memory_gb"] == 256

    def test_below_smallest_size_is_none(self) -> None:
        assert MetalRecipes.recipe_for(35) is None
        assert MetalRecipes.recipe_for(1) is None
        assert MetalRecipes.recipe_for(0) is None

    def test_negative_is_none(self) -> None:
        assert MetalRecipes.recipe_for(-1) is None


class TestWarningFor:
    """warning_for: the small-memory warning and its fallback branches."""

    def test_below_threshold_warns(self) -> None:
        assert MetalRecipes.warning_for(32) == SMALL_MEMORY_WARNING
        assert MetalRecipes.warning_for(35.5) == SMALL_MEMORY_WARNING

    def test_at_threshold_does_not_warn(self) -> None:
        assert MetalRecipes.warning_for(36) is None

    def test_above_threshold_does_not_warn(self) -> None:
        assert MetalRecipes.warning_for(48) is None
        assert MetalRecipes.warning_for(256) is None

    def test_zero_means_unknown_and_does_not_warn(self) -> None:
        assert MetalRecipes.warning_for(0) is None

    def test_negative_does_not_warn(self) -> None:
        assert MetalRecipes.warning_for(-1) is None
