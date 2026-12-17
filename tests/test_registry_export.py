"""The Metal recipe export: round trip against the committed fixture the Rust reader tests."""

import json

from dreamference.hardware.metal_recipes import SMALL_MEMORY_WARNING, MetalRecipes
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry


def test_the_fixture_is_the_export():
    assert MetalRecipes.fixture_path().read_text(encoding="utf-8") == MetalRecipes.export_json()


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


def test_the_64_and_128_gb_tiers_leave_the_session_count_to_the_engine():
    # An explicit count is refused when it does not fit beside the host reserve, and cannot shrink to one
    # when apps hold memory; without one ragon-serve starts what fits and says so (owner ruling 12-08).
    by_size = {r["memory_gb"]: r for r in MetalRecipes.export()["recipes"]}
    for size in (64, 128):
        assert "sessions" not in by_size[size] and "batch" not in by_size[size]
    assert by_size[64]["max_context"] == 131072
    assert by_size[256]["sessions"] == 8
    assert all(by_size[size]["sessions"] == 2 for size in (36, 48))


def test_a_mac_below_36_gb_gets_the_plain_warning_and_is_still_served():
    assert MetalRecipes.warning_for(34.4) == SMALL_MEMORY_WARNING
    assert MetalRecipes.warning_for(38.7) is None and MetalRecipes.warning_for(0) is None
    exported = MetalRecipes.export()
    assert exported["small_memory_below_gb"] == 36
    assert exported["small_memory_warning"] == SMALL_MEMORY_WARNING


def test_the_admin_dashboard_lists_the_small_memory_warning_for_a_small_node():
    from dreamference.admin.runner import AdminRunner

    def kinds(total):
        memory = {"usedGb": 1.0, "totalGb": total, "availableGb": total - 1.0}
        problems = AdminRunner._dashboard_problems(
            up=True,
            items={},
            disk=(False, 100),
            memory=memory,
            last_backup={"state": "ok"},
            last_update={},
        )
        return [p["kind"] for p in problems]

    assert "small-memory" in kinds(34.4) and "small-memory" not in kinds(68.7)
