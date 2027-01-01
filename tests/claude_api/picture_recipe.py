"""Whether a platform's own launch recipe has its node take images (CL-20).

A native conformance run must not learn from the node what the node has to do. This reads it from the
recipe that the product starts the engine with, so a node that lost its image input fails the run.
"""

import sys
from pathlib import Path
from typing import Any, Final

ROOT: Final = Path(__file__).resolve().parents[2]


def takes_images(platform: str, memory_gb: int | None = None) -> bool:
    """What the recipe of the default model says for a platform; only a plain False is a no.

    Args:
        platform: The platform's name in the public table.
        memory_gb: A Mac's memory, which picks its recipe; None for the Mac of the gate (MN5).
    """
    if str(ROOT) not in sys.path:
        sys.path.append(str(ROOT))
    from dreamference.hardware import metal_recipes
    from dreamference.hardware.gpu_platform import PLATFORM_GB10
    from dreamference.hardware.model_matrix_registry import ENGINE_RAGON, ModelMatrixRegistry
    from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

    class AnyHip(VLLMServerManager):
        """The cut that the HIP build's recipe gets, whatever this machine's own memory is."""

        platform_plan_of = staticmethod(lambda recipe: (1, 1, 1))

    recipe: dict[str, Any] | None
    if platform == "macos":
        recipes = metal_recipes.MetalRecipes
        memory = metal_recipes.METAL_GATE_MEMORY_GB if memory_gb is None else memory_gb
        # Below the smallest recipe a Mac starts with that one (`node_recipe` in mac_engine.rs).
        recipe = recipes.recipe_for(memory) or recipes.export()["recipes"][0]
    else:
        recipe = ModelMatrixRegistry.shared_recipe(metal_recipes.METAL_MODEL_KEY, ENGINE_RAGON)
        recipe = ModelMatrixRegistry.for_platform(recipe, PLATFORM_GB10)
        if platform.endswith("-amd"):
            recipe = AnyHip.with_platform_plan(recipe)
    return (recipe or {}).get("vision") is not False


def fits(platform: str, images: Any) -> bool:
    """Whether a receipt's `images` say what the recipe asks, and that the node did it."""
    if not isinstance(images, dict):
        return False
    memory = images.get("memory_gb")
    if memory is not None and type(memory) is not int:
        return False
    asked = takes_images(platform, memory)
    return images.get("recipe") is asked and images.get("node") is asked
