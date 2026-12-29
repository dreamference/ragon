"""The platform layer of the registry and the launch: per-platform image, GPU arguments and the fit.

strix-halo-linux is the AMD Strix Halo node (gfx1151, ROCm/HIP) on Linux. Nothing here touches a
GPU or Docker: the platform comes from DREAMFERENCE_PLATFORM and the GPU memory is faked.
"""

import subprocess
import sys
from pathlib import Path

import pytest
from test_ragon_serve_engine import _stub_start, split_at_image

from dreamference.hardware import gpu_platform
from dreamference.hardware.gpu_platform import (
    GB10_GPU_ARGS,
    PLATFORM_ENV,
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
    current_platform,
    gpu_docker_args,
    platform_ragon_plan,
    strix_paged_plan,
)
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_MODEL_ALIAS,
    ENGINE_RAGON,
    QWEN38_RAGON_GB10_LAUNCH,
    QWEN38_RAGON_HIP_IMAGE,
    QWEN38_RAGON_IMAGE,
    ModelMatrixRegistry,
    image_for_platform,
    require_pinned_image,
)
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

PIN_SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "pin_ragon_serve_image.py"


@pytest.fixture
def strix(monkeypatch):
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)


def test_the_platform_comes_from_the_environment_else_the_gb10(monkeypatch):
    monkeypatch.delenv(PLATFORM_ENV, raising=False)
    monkeypatch.setattr(gpu_platform, "PCI_DEVICES_DIR", Path("/nonexistent"))
    assert current_platform() == PLATFORM_GB10
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    assert current_platform() == PLATFORM_STRIX_HALO_LINUX
    monkeypatch.setenv(PLATFORM_ENV, "tpu")
    with pytest.raises(ValueError):
        current_platform()


def test_each_platform_gives_the_container_its_own_gpu_arguments(monkeypatch, tmp_path):
    monkeypatch.setattr(gpu_platform, "DEVICE_ROOT", tmp_path)
    assert gpu_docker_args(PLATFORM_GB10) == ["--gpus", "all"] == list(GB10_GPU_ARGS)
    amd = gpu_docker_args(PLATFORM_STRIX_HALO_LINUX)
    assert "--gpus" not in amd
    assert amd[: 2 * 2] == ["--device", "/dev/kfd", "--device", "/dev/dri"]
    assert "seccomp=unconfined" in amd and "memlock=-1" in amd and "--ipc=host" in amd
    assert [amd[i + 1] for i, a in enumerate(amd) if a == "--group-add"] == ["video", "render"]


@pytest.mark.parametrize(
    ("vram_gb", "plan"),
    [
        (68.7, (3, 9996, 159808)),
        (128.0, (10, 32768, 196608)),  # never more than the recipe
        (38.65, (0, 0, 0)),  # the production reserve leaves no page pool
        (34.0, (0, 0, 0)),
        (20.0, (0, 0, 0)),  # nothing fits: refuse
        (0.0, (0, 0, 0)),
    ],
)
def test_the_paged_plan_is_sized_from_the_measured_carve_out(vram_gb, plan):
    assert strix_paged_plan(vram_gb, 10, 32768, 196608) == plan


def test_only_strix_cuts_the_recipe_from_the_gpu_memory(monkeypatch):
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 68.7)
    assert platform_ragon_plan(10, 32768, 196608, PLATFORM_GB10) is None
    assert platform_ragon_plan(10, 32768, 196608, PLATFORM_STRIX_HALO_LINUX) == (3, 9996, 159808)


def test_the_strix_recipe_starts_without_the_vision_tower_the_hip_build_lacks(monkeypatch):
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 68.7)
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    cut = VLLMServerManager.with_platform_plan({"engine": "ragon", "sessions": 10, "vision": True})
    assert cut["vision"] is False and cut["sessions"] == 3
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    assert VLLMServerManager.with_platform_plan({"engine": "ragon", "vision": True}) is None


def test_the_strix_launch_cuts_the_recipe_once_for_the_sessions_start_server_chose(monkeypatch):
    # start_server passes the cut's 3 sessions; cutting the 3-session recipe again kept the full
    # recipe's pool per session and launched 1 session at a longer context.
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 68.7)
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    cmd = VLLMServerManager().build_launch_command(
        model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON, ragon_sessions=3
    )
    _, server = split_at_image(cmd, QWEN38_RAGON_HIP_IMAGE)

    def arg(flag):
        return server[server.index(flag) + 1]

    assert (arg("--sessions"), arg("--kv-pool-mb"), arg("--max-context")) == ("3", "9996", "159808")
    assert arg("--vision") == "off"


def test_the_gpu_memory_is_the_reserved_carve_out_never_the_gtt(tmp_path, monkeypatch):
    dev = tmp_path / "card1" / "device"
    dev.mkdir(parents=True)
    monkeypatch.setattr(gpu_platform, "DRM_ROOT", tmp_path)
    (dev / "vendor").write_text("0x1002\n", encoding="utf-8")
    (dev / "mem_info_gtt_total").write_text(str(40 * 10**9), encoding="utf-8")
    (dev / "mem_info_vram_total").write_text(str(int(68.7e9)), encoding="utf-8")
    assert gpu_platform.strix_usable_gpu_gb() == pytest.approx(68.7)
    (dev / "mem_info_vram_total").write_text(str(2 * 10**9), encoding="utf-8")
    assert gpu_platform.strix_usable_gpu_gb() == pytest.approx(2.0)
    monkeypatch.setattr(gpu_platform, "DRM_ROOT", tmp_path / "none")
    assert gpu_platform.strix_usable_gpu_gb() == 0.0


def test_the_registry_resolves_one_recipe_key_to_an_image_per_platform(monkeypatch):
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    gb10 = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert gb10["docker_image"] == QWEN38_RAGON_IMAGE
    assert gb10["images"][PLATFORM_GB10] == QWEN38_RAGON_IMAGE
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    amd = ModelMatrixRegistry.get_launch_overrides(DEFAULT_MODEL_ALIAS, ENGINE_RAGON)
    assert amd["docker_image"] == QWEN38_RAGON_HIP_IMAGE
    assert QWEN38_RAGON_HIP_IMAGE.startswith("ghcr.io/dreamference/ragon-serve-hip@sha256:")
    # The DGX Spark's own launch is all that differs besides, and the key that holds it is gone.
    own = QWEN38_RAGON_GB10_LAUNCH
    assert {k: v for k, v in gb10.items() if amd.get(k) != v} == {
        **own,
        "docker_image": QWEN38_RAGON_IMAGE,
    }
    assert set(gb10) - set(amd) == {"structured_output"} and set(amd) <= set(gb10)
    assert amd["kv_pages"] is True and (amd["flat_sessions"], amd["flat_batch"]) == (4, 4)
    assert "platform_overrides" not in gb10
    with pytest.raises(ValueError, match="no ragon-serve image"):
        image_for_platform({PLATFORM_GB10: "x"}, PLATFORM_STRIX_HALO_LINUX)


def test_both_images_are_pinned_and_a_placeholder_is_refused():
    with pytest.raises(ValueError, match="not pinned"):
        require_pinned_image("image@sha256:" + "0" * 64)
    assert require_pinned_image(QWEN38_RAGON_HIP_IMAGE) == QWEN38_RAGON_HIP_IMAGE
    assert require_pinned_image(QWEN38_RAGON_IMAGE) == QWEN38_RAGON_IMAGE


def test_the_old_gb10_flag_is_still_read_and_the_platforms_are_a_set():
    spec = ModelMatrixRegistry.get_spec(DEFAULT_MODEL_ALIAS)
    assert spec.compatible_gb10 is True
    assert spec.compatible_with(PLATFORM_GB10) and spec.compatible_with(PLATFORM_STRIX_HALO_LINUX)
    other = next(s for s in ModelMatrixRegistry.MATRIX.values() if s is not spec)
    assert other.compatible_platforms == frozenset({PLATFORM_GB10})
    assert not other.compatible_with(PLATFORM_STRIX_HALO_LINUX)


def test_the_launch_command_has_the_device_args_and_no_gpus_flag_on_strix(monkeypatch):
    # Paged on both: a DGX Spark starts flat by default, and tells the engine about its grammars.
    monkeypatch.setenv("DREAMFERENCE_RAGON_PAGING", "1")
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_GB10)
    gb10 = VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON)
    grammars = gb10.index("RAGON_STRUCTURED=0")
    del gb10[grammars - 1 : grammars + 1]
    gb10_prefix, gb10_server = split_at_image(gb10, QWEN38_RAGON_IMAGE)
    at = gb10_prefix.index("--gpus")
    assert gb10_prefix[at : at + 2] == ["--gpus", "all"]

    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    amd = VLLMServerManager().build_launch_command(model=DEFAULT_MODEL_ALIAS, engine=ENGINE_RAGON)
    amd_prefix, amd_server = split_at_image(amd, QWEN38_RAGON_HIP_IMAGE)
    assert "--gpus" not in amd_prefix
    gpu_args = gpu_docker_args(PLATFORM_STRIX_HALO_LINUX)
    assert amd_prefix[at : at + len(gpu_args)] == gpu_args
    # Byte-identical otherwise: swapping the GPU arguments back gives the GB10's command.
    restored = [*amd_prefix[:at], "--gpus", "all", *amd_prefix[at + len(gpu_args) :]]
    assert restored == gb10_prefix and amd_server == gb10_server


def _start_on_strix(monkeypatch, usable_gb):
    monkeypatch.setenv(PLATFORM_ENV, PLATFORM_STRIX_HALO_LINUX)
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: usable_gb)
    mgr = VLLMServerManager()
    calls: dict = {}
    _stub_start(monkeypatch, mgr, calls)
    monkeypatch.setattr(
        mgr,
        "build_launch_command",
        lambda **kwargs: calls.setdefault("sessions", kwargs.get("ragon_sessions")) and None,
    )
    monkeypatch.setattr(
        mgr,
        "ragon_serve_plan",
        lambda *a, **k: {
            "sessions": a[2]["sessions"],
            "batch": a[2]["batch"],
            "max_context": 196608,
            "planned_bytes": 10_000_000_000,
        },
    )
    return mgr, calls


def test_start_on_strix_starts_with_the_sessions_that_fit_and_says_so(monkeypatch, capsys):
    mgr, calls = _start_on_strix(monkeypatch, 68.7)
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["sessions"] == 3
    assert "fits 3 of 10 sessions at 159,808 tokens (KV pool 9996 MiB)" in capsys.readouterr().out


def test_start_on_strix_refuses_below_one_session(monkeypatch, capsys):
    mgr, calls = _start_on_strix(monkeypatch, 42.95)
    with pytest.raises((SystemExit, RuntimeError)):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert "sessions" not in calls
    said = capsys.readouterr().out
    assert "Not enough GPU memory for one ragon-serve session" in said
    # Tracker #4747: a refusal of 40 GiB must not name 36-40 GB as the setting that helps.
    assert "36-40" not in said and "client only" in said


def _start_on_strix_with_host(monkeypatch, plan_extra, available_gb):
    """A Strix start whose engine plans the production layout (46.2 GB) with `available_gb` of host RAM."""
    from dreamference.hardware.hardware_telemetry import HardwareTelemetry

    mgr, calls = _start_on_strix(monkeypatch, 68.7)
    monkeypatch.setattr(
        mgr,
        "ragon_serve_plan",
        lambda *a, **k: {
            "sessions": a[2]["sessions"],
            "batch": a[2]["batch"],
            "max_context": 160064,
            "planned_bytes": 46_200_000_000,
            **plan_extra,
        },
    )
    monkeypatch.setattr(
        "dreamference.hardware.hardware_manager.HardwareManager.detect_gb10_hardware",
        classmethod(
            lambda cls: HardwareTelemetry(
                is_gb10=False,
                gpu_name="AMD Radeon 8060S",
                driver_version="0",
                arch="x86_64",
                total_unified_memory_gb=65.5,
                available_memory_gb=available_gb,
                used_memory_gb=65.5 - available_gb,
                vram_gb=68.7,
            )
        ),
    )
    return mgr, calls


def test_a_strix_start_counts_only_the_host_part_of_the_plan_against_host_ram(monkeypatch, capsys):
    # A 128 GB Strix Halo after host setup: 51.4 GB available. The engine's plan lives in the carve-out
    # (host_planned_bytes 0), so host RAM needs the reserve, the load peak and the forge only.
    mgr, calls = _start_on_strix_with_host(monkeypatch, {"host_planned_bytes": 0}, 51.4)
    with pytest.raises(TypeError):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert calls["sessions"] == 3
    assert "Not enough memory" not in capsys.readouterr().out


def test_a_plan_without_a_host_part_is_all_host_memory_as_on_the_gb10(monkeypatch, capsys):
    mgr, _calls = _start_on_strix_with_host(monkeypatch, {}, 51.4)
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    assert "Not enough memory to start ragon-serve" in capsys.readouterr().out


def test_a_strix_start_still_refuses_when_host_ram_cannot_keep_the_reserve(monkeypatch, capsys):
    mgr, _ = _start_on_strix_with_host(monkeypatch, {"host_planned_bytes": 0}, 15.0)
    with pytest.raises(SystemExit):
        mgr.start_server(model=DEFAULT_MODEL_ALIAS, background=True, engine=ENGINE_RAGON)
    out = capsys.readouterr().out
    assert "Not enough memory to start ragon-serve" in out
    assert "46.20 GB of it in the GPU's carve-out, not host memory" in out


def test_the_strix_compatibility_check_uses_the_measured_gpu_memory(monkeypatch, strix):
    monkeypatch.setattr(gpu_platform, "strix_usable_gpu_gb", lambda: 68.7)
    monkeypatch.setattr("dreamference.hardware.hardware_manager.strix_usable_gpu_gb", lambda: 68.7)
    ok, _ = HardwareManager.check_model_compatibility(DEFAULT_MODEL_ALIAS)
    assert ok
    monkeypatch.setattr("dreamference.hardware.hardware_manager.strix_usable_gpu_gb", lambda: 10.0)
    ok, msg = HardwareManager.check_model_compatibility(DEFAULT_MODEL_ALIAS)
    assert not ok and "GPU-usable" in msg
    ok, msg = HardwareManager.check_model_compatibility("the-122b-not-on-strix")
    assert ok  # unknown model: unchanged behaviour


def test_pin_script_moves_only_the_hip_pin_with_platform(tmp_path):
    registry = tmp_path / "registry.py"
    source = Path(gpu_platform.__file__).parent / "model_matrix_registry.py"
    registry.write_text(source.read_text(encoding="utf-8"), encoding="utf-8")
    digest = "sha256:" + "ab" * 32
    run = subprocess.run(
        [
            sys.executable,
            str(PIN_SCRIPT),
            "c" * 40,
            digest,
            "--platform",
            "strix-halo-linux",
            "--registry",
            str(registry),
        ],
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert run.returncode == 0, run.stderr
    new = registry.read_text(encoding="utf-8")
    assert f"ragon-serve-hip@{digest}" in new
    assert QWEN38_RAGON_IMAGE in new and new.count("c" * 40) == 1
    assert f'QWEN38_RAGON_HIP_ENGINE_COMMIT: Final[str] = "{"c" * 40}"' in new
