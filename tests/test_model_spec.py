"""Unit tests for dreamference.hardware.model_spec."""

from dataclasses import fields

from dreamference.hardware.gpu_platform import PLATFORM_GB10, PLATFORM_STRIX_HALO_LINUX
from dreamference.hardware.model_spec import ModelSpec


def _make_spec(
    *,
    compatible_gb10: bool = True,
    compatible_platforms: frozenset[str] | None = None,
) -> ModelSpec:
    return ModelSpec(
        name="Example Coder 32B",
        params_b=32.0,
        supported_precisions=["BF16", "FP8"],
        min_memory_gb=36.0,
        max_memory_gb=72.0,
        compatible_gb10=compatible_gb10,
        notes="Balanced coding checkpoint.",
        hf_repo_id="org/example-coder-32b",
        compatible_platforms=compatible_platforms,
    )


def test_required_fields_and_defaults() -> None:
    spec = _make_spec()
    assert spec.name == "Example Coder 32B"
    assert spec.params_b == 32.0
    assert spec.supported_precisions == ["BF16", "FP8"]
    assert spec.min_memory_gb == 36.0
    assert spec.max_memory_gb == 72.0
    assert spec.compatible_gb10 is True
    assert spec.notes == "Balanced coding checkpoint."
    assert spec.hf_repo_id == "org/example-coder-32b"
    assert spec.launch_overrides == {}
    assert spec.engine_recipes == {}
    assert spec.supports_vision is False
    assert spec.is_diffusion is False
    assert spec.swe_bench_max_parallel is None
    assert spec.compatible_platforms == frozenset({PLATFORM_GB10})


def test_explicit_optional_fields() -> None:
    platforms = frozenset({PLATFORM_GB10, PLATFORM_STRIX_HALO_LINUX})
    overrides = {"docker_image": "vllm-custom:1", "load_transient_gb": 8.0, "env": {"FLAG": "1"}}
    recipes = {"sglang": {"engine": "sglang", "tp_size": 1}}
    spec = ModelSpec(
        name="Vision Diffusion 14B",
        params_b=14.5,
        supported_precisions=["NVFP4"],
        min_memory_gb=12.0,
        max_memory_gb=28.0,
        compatible_gb10=True,
        notes="Multimodal diffusion model.",
        hf_repo_id="org/vision-diffusion-14b",
        launch_overrides=overrides,
        engine_recipes=recipes,
        supports_vision=True,
        is_diffusion=True,
        swe_bench_max_parallel=4,
        compatible_platforms=platforms,
    )
    assert spec.launch_overrides == overrides
    assert spec.engine_recipes == recipes
    assert spec.supports_vision is True
    assert spec.is_diffusion is True
    assert spec.swe_bench_max_parallel == 4
    assert spec.compatible_platforms == platforms


def test_default_factory_dicts_are_independent_per_instance() -> None:
    first = _make_spec()
    second = _make_spec()
    first.launch_overrides["tensor_parallel_size"] = 1
    first.engine_recipes["ragon"] = {"engine": "ragon"}
    assert second.launch_overrides == {}
    assert second.engine_recipes == {}


def test_post_init_derives_compatible_platforms_from_gb10_flag() -> None:
    gb10_spec = _make_spec(compatible_gb10=True)
    non_gb10_spec = _make_spec(compatible_gb10=False)

    assert gb10_spec.compatible_platforms == frozenset({PLATFORM_GB10})
    assert non_gb10_spec.compatible_platforms == frozenset()


def test_post_init_preserves_explicit_compatible_platforms() -> None:
    empty_explicit = _make_spec(compatible_gb10=True, compatible_platforms=frozenset())
    strix = frozenset({PLATFORM_STRIX_HALO_LINUX})
    strix_only = _make_spec(compatible_gb10=False, compatible_platforms=strix)
    assert empty_explicit.compatible_platforms == frozenset()
    assert strix_only.compatible_platforms == strix


def test_compatible_with_derived_platforms() -> None:
    gb10_spec = _make_spec(compatible_gb10=True)
    non_gb10_spec = _make_spec(compatible_gb10=False)
    assert gb10_spec.compatible_with(PLATFORM_GB10) is True
    assert gb10_spec.compatible_with(PLATFORM_STRIX_HALO_LINUX) is False
    assert gb10_spec.compatible_with("unknown-platform") is False
    assert non_gb10_spec.compatible_with(PLATFORM_GB10) is False
    assert non_gb10_spec.compatible_with(PLATFORM_STRIX_HALO_LINUX) is False


def test_compatible_with_honours_gb10_flag_and_explicit_platforms() -> None:
    both_platforms = frozenset({PLATFORM_GB10, PLATFORM_STRIX_HALO_LINUX})
    gb10_vetoed = _make_spec(compatible_gb10=False, compatible_platforms=both_platforms)
    empty_platforms = _make_spec(compatible_gb10=True, compatible_platforms=frozenset())
    assert gb10_vetoed.compatible_with(PLATFORM_GB10) is False
    assert gb10_vetoed.compatible_with(PLATFORM_STRIX_HALO_LINUX) is True
    assert empty_platforms.compatible_with(PLATFORM_GB10) is False


def test_compatible_with_handles_none_platforms_after_mutation() -> None:
    spec = _make_spec(compatible_gb10=True)
    spec.compatible_platforms = None
    assert spec.compatible_with(PLATFORM_GB10) is False
    assert spec.compatible_with(PLATFORM_STRIX_HALO_LINUX) is False


def test_dataclass_equality_and_field_schema() -> None:
    expected = [
        "name",
        "params_b",
        "supported_precisions",
        "min_memory_gb",
        "max_memory_gb",
        "compatible_gb10",
        "notes",
        "hf_repo_id",
        "launch_overrides",
        "engine_recipes",
        "supports_vision",
        "is_diffusion",
        "swe_bench_max_parallel",
        "compatible_platforms",
        "role",
        "exclusive",
        "mmap_weights_gb",
    ]
    assert [f.name for f in fields(ModelSpec)] == expected
    explicit_gb10 = _make_spec(
        compatible_gb10=True, compatible_platforms=frozenset({PLATFORM_GB10})
    )
    assert _make_spec(compatible_gb10=True) == explicit_gb10
