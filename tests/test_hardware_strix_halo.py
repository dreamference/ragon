"""An AMD Strix Halo on Linux, from fake sysfs and procfs trees: detection, memory rule, host safety."""

import os
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest

from dreamference.hardware import gpu_platform
from dreamference.hardware.gpu_platform import (
    PLATFORM_ENV,
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
    TIER_ENTRY,
    TIER_FULL,
    StrixHaloMemory,
    current_platform,
    detect_strix_halo,
    kernel_meets_strix_floor,
    kfd_has_svm,
    read_strix_memory,
    strix_memory_verdict,
    strix_stuck_gpu_memory,
)
from dreamference.hardware.hardware_manager import HardwareManager
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

GIB = 2**30
SVM = 0x08000000


def _uname(machine: str, release: str):
    return lambda: type("U", (), {"machine": machine, "release": release, "sysname": "Linux"})()


MACHINE_DEFAULTS: dict[str, Any] = {
    "pci": ("0x1002", "0x1586"),
    "gfx": "110501",
    "arch": "x86_64",
    "kernel": "7.0.0-43-generic",
    "vram": 64 * GIB,
    "gtt": 31 * GIB,
    "vram_used": 400 * 2**20,
    "gtt_used": 20 * 2**20,
    "mem_kb": 65466940,
    "capability": SVM | 0x1,
}


def fake_machine(root: Path, monkeypatch: pytest.MonkeyPatch, **changes: Any) -> None:
    """Writes the PCI, KFD, DRM and /proc files of a machine and points gpu_platform at them."""
    facts = {**MACHINE_DEFAULTS, **changes}
    pci, gfx, arch, kernel = facts["pci"], facts["gfx"], facts["arch"], facts["kernel"]
    vram, gtt, mem_kb = facts["vram"], facts["gtt"], facts["mem_kb"]
    shutil.rmtree(root, ignore_errors=True)
    (root / "pci").mkdir(parents=True)
    if pci:
        slot = root / "pci" / ("0000-c5-00.0" if os.name == "nt" else "0000:c5:00.0")
        slot.mkdir()
        (slot / "vendor").write_text(pci[0] + "\n", encoding="utf-8")
        (slot / "device").write_text(pci[1] + "\n", encoding="utf-8")
    for number, target in enumerate(("0", gfx) if gfx else ("0",)):
        node = root / "kfd" / str(number)
        node.mkdir(parents=True)
        (node / "properties").write_text(
            f"simd_count 80\ngfx_target_version {target}\ncapability {facts['capability']}\n",
            encoding="utf-8",
        )
    card = root / "drm" / "card0" / "device"
    card.mkdir(parents=True)
    other = root / "drm" / "card1" / "device"
    other.mkdir(parents=True)
    (other / "vendor").write_text("0x8086\n", encoding="utf-8")
    (other / "mem_info_vram_total").write_text(f"{999 * GIB}\n", encoding="utf-8")
    (card / "vendor").write_text("0x1002\n", encoding="utf-8")
    for name, value in (
        ("vram_total", vram),
        ("gtt_total", gtt),
        ("vram_used", facts["vram_used"]),
        ("gtt_used", facts["gtt_used"]),
    ):
        (card / f"mem_info_{name}").write_text(f"{value}\n", encoding="utf-8")
    (root / "meminfo").write_text(
        f"MemTotal:       {mem_kb} kB\nMemAvailable:   {mem_kb - 3000000} kB\n", encoding="utf-8"
    )
    monkeypatch.setattr(gpu_platform, "PCI_DEVICES_DIR", root / "pci")
    monkeypatch.setattr(gpu_platform, "KFD_NODES_DIR", root / "kfd")
    monkeypatch.setattr(gpu_platform, "DRM_ROOT", root / "drm")
    monkeypatch.setattr(gpu_platform, "MEMINFO_PATH", root / "meminfo")
    monkeypatch.setattr(gpu_platform, "_is_linux_host", lambda: True)
    monkeypatch.setattr(os, "uname", _uname(arch, kernel), raising=False)
    monkeypatch.delenv(PLATFORM_ENV, raising=False)
    monkeypatch.setattr(
        HardwareManager, "_query_nvidia_smi", staticmethod(lambda: ("N/A", "N/A", 0.0))
    )
    monkeypatch.setattr(
        HardwareManager, "detect_gb10_hardware", lambda: type("H", (), {"is_gb10": False})()
    )


def test_a_strix_halo_is_found_from_pci_and_kfd_facts(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch)
    assert detect_strix_halo()
    assert current_platform() == PLATFORM_STRIX_HALO_LINUX
    assert HardwareManager.detect_platform() == PLATFORM_STRIX_HALO_LINUX


@pytest.mark.parametrize(
    "overrides",
    [
        {"pci": ("0x1002", "0x1585")},  # another AMD APU
        {"gfx": "110000"},  # a different gfx target
        {"gfx": None},  # the driver names no GPU
        {"pci": ("0x8086", "0x1586")},  # not AMD
        {"pci": None},
        {"arch": "aarch64"},
    ],
)
def test_a_generic_x86_client_is_no_strix_halo_and_stays_the_gb10_default(
    tmp_path, monkeypatch, overrides
):
    fake_machine(tmp_path, monkeypatch, **overrides)
    assert not detect_strix_halo()
    assert HardwareManager.detect_platform() is None
    assert current_platform() == PLATFORM_GB10


def test_a_gb10_is_found_by_its_own_test(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch, pci=None, gfx=None, arch="aarch64")
    monkeypatch.setattr(
        HardwareManager, "detect_gb10_hardware", lambda: type("H", (), {"is_gb10": True})()
    )
    assert HardwareManager.detect_platform() == PLATFORM_GB10


def test_the_memory_is_read_from_the_amd_card_and_meminfo(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch)
    memory = read_strix_memory()
    assert memory.vram_total == 64 * GIB and memory.gtt_total == 31 * GIB
    assert memory.mem_total == 65466940 * 1024
    assert memory.mem_available == (65466940 - 3000000) * 1024
    assert memory.nominal_total == memory.mem_total + 64 * GIB
    monkeypatch.setattr(gpu_platform, "DRM_ROOT", tmp_path / "none")
    monkeypatch.setattr(gpu_platform, "MEMINFO_PATH", tmp_path / "none")
    assert read_strix_memory() == StrixHaloMemory()


def _memory(vram_gib: float, ram_gib: float) -> StrixHaloMemory:
    return StrixHaloMemory(vram_total=int(vram_gib * GIB), mem_total=int(ram_gib * GIB))


def test_the_128gb_machine_with_a_64gib_carve_out_runs_at_full_speed():
    tier, text = strix_memory_verdict(_memory(64, 62.4))
    assert tier == TIER_FULL and "GPU carve-out 64.0 GiB" in text


@pytest.mark.parametrize("ram_gib", [16, 26, 70])
@pytest.mark.parametrize("vram_gib", [34, 36, 38, 40, 44, 48, 52, 54, 55, 56, 60, 64, 96])
def test_every_carve_out_called_a_node_starts_one_session(vram_gib, ram_gib):
    """Tracker #4747: the platform check called 34 to 54 GiB a node, and the planner gave it nothing."""
    memory = _memory(vram_gib, ram_gib)
    tier, text = strix_memory_verdict(memory)
    sessions = gpu_platform.strix_paged_plan(memory.vram_total / 1e9, 10, 32768, 196608)[0]
    assert tier is None or sessions >= 1, text


def test_the_smallest_carve_out_of_a_node_starts_one_session():
    assert gpu_platform.strix_paged_plan(gpu_platform.STRIX_MIN_VRAM_GB, 10, 32768, 196608)[0] == 1


@pytest.mark.parametrize("vram_gib", [36, 40])
def test_a_64gb_machine_is_refused_and_told_it_is_a_client(vram_gib):
    tier, text = strix_memory_verdict(_memory(vram_gib, 62 - vram_gib))
    assert tier is None and "client only" in text and "36-40" not in text


def test_a_big_carve_out_with_little_ram_left_is_an_entry_node_or_refused():
    assert strix_memory_verdict(_memory(60, 20))[0] == TIER_ENTRY
    tier, text = strix_memory_verdict(_memory(60, 14))
    assert tier is None and "too large" in text


def test_the_factory_auto_carve_out_is_refused_with_the_firmware_setting():
    tier, text = strix_memory_verdict(_memory(2, 120))
    assert tier is None
    assert "UMA Frame Buffer Size / iGPU Memory / Variable Graphics Memory" in text
    assert "set 64 GB on a 128 GB machine; a 64 GB machine is client only" in text
    assert "borrowed system RAM" in text and "does not change firmware" in text


def test_a_116gb_carve_out_starving_linux_is_refused():
    tier, text = strix_memory_verdict(_memory(116, 10))
    assert tier is None and "too large" in text and "UMA Frame Buffer Size" in text


@pytest.mark.parametrize(
    ("release", "accepted"),
    [
        ("7.0.0-43-generic", True),
        ("6.19.2-1-generic", True),
        ("6.18.4-061804-generic", True),
        ("6.18.3-1-generic", False),
        ("6.17.0-19-generic", True),
        ("6.17.0-14-generic", False),
        ("6.14.0-1018-oem", True),
        ("6.14.0-1017-oem", False),
        ("6.8.0-31-generic", False),
        ("6.18.4", True),
        ("5.15.0-100-generic", False),
    ],
)
def test_the_kernel_floor(release, accepted):
    assert kernel_meets_strix_floor(release) is accepted


def test_kfd_svm_comes_from_the_capability_bit(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch, capability=SVM)
    assert kfd_has_svm() is True
    fake_machine(tmp_path, monkeypatch, capability=0x1)
    assert kfd_has_svm() is False
    fake_machine(tmp_path, monkeypatch, gfx=None)
    assert kfd_has_svm() is None


def test_stuck_gpu_memory_is_refused_with_the_exact_figures_only_without_an_engine():
    held = StrixHaloMemory(vram_used=40 * GIB + 5, gtt_used=3 * GIB)
    message = strix_stuck_gpu_memory(held, engine_running=False)
    assert message and "GPU memory still held by a dead process; reboot needed" in message
    assert str(40 * GIB + 5) in message and f"{3 * GIB}" in message
    assert strix_stuck_gpu_memory(held, engine_running=True) is None
    assert (
        strix_stuck_gpu_memory(StrixHaloMemory(vram_used=8 * GIB, gtt_used=8 * GIB), False) is None
    )
    assert strix_stuck_gpu_memory(StrixHaloMemory(gtt_used=8 * GIB + 1), False) is not None


def _problems(engine_running=False):
    original = VLLMServerManager._process_argv
    VLLMServerManager._process_argv = staticmethod(  # type: ignore[assignment]
        lambda name: ["ragon-serve"] if engine_running and name == "ragon-serve" else None
    )
    try:
        return VLLMServerManager._strix_halo_problems()
    finally:
        VLLMServerManager._process_argv = original  # type: ignore[method-assign]


def test_the_preflight_passes_a_clean_128gb_strix_halo(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch)
    assert _problems() == []


def test_the_preflight_refuses_stuck_vram_or_gtt_after_a_kill(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch, vram_used=30 * GIB)
    found = _problems()
    assert len(found) == 1 and "reboot needed" in found[0] and str(30 * GIB) in found[0]
    fake_machine(tmp_path, monkeypatch, gtt_used=9 * GIB)
    assert "reboot needed" in _problems()[0]
    # The same counters with an engine alive are its own memory.
    assert _problems(engine_running=True) == []


def test_the_preflight_names_a_low_kernel_missing_svm_and_the_carve_out(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch, kernel="6.8.0-31-generic", capability=1, vram=2 * GIB)
    found = "\n".join(_problems())
    assert "Kernel 6.8.0-31-generic is below the floor" in found
    assert "0x08000000" in found
    assert "UMA Frame Buffer Size" in found


def test_check_host_safety_stops_on_a_strix_halo_with_stuck_memory(tmp_path, monkeypatch, capsys):
    fake_machine(tmp_path, monkeypatch, vram_used=20 * GIB)
    monkeypatch.setattr(shutil, "which", lambda name: "/usr/bin/" + name)
    monkeypatch.setattr(VLLMServerManager, "_oom_handler_problem", classmethod(lambda cls: None))
    monkeypatch.setattr(VLLMServerManager, "_swap_total_gb", classmethod(lambda cls: 64.0))
    monkeypatch.setattr(VLLMServerManager, "_sysctl_int", classmethod(lambda cls, name: 10**9))
    monkeypatch.setattr(VLLMServerManager, "_process_argv", staticmethod(lambda name: None))
    with pytest.raises(SystemExit):
        VLLMServerManager.check_host_safety()
    assert "GPU memory still held by a dead process; reboot needed" in capsys.readouterr().out


def test_the_gb10_has_no_strix_checks_and_keeps_its_nvidia_ones(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch, pci=None, gfx=None)
    assert current_platform() == PLATFORM_GB10
    assert VLLMServerManager._strix_halo_problems() == []
    assert HostSafetySetup._strix_halo_step() is None
    monkeypatch.setattr(
        shutil, "which", lambda name: "/usr/bin/docker" if name == "docker" else None
    )
    step = HostSafetySetup._container_step()
    assert step and step["name"] == "install the NVIDIA Container Toolkit"


def test_a_strix_halo_never_asks_for_the_nvidia_toolkit(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch)
    monkeypatch.setattr(shutil, "which", lambda name: None)
    step = HostSafetySetup._container_step()
    assert step and step["name"] == "install Docker" and "NVIDIA" not in str(step)
    monkeypatch.setattr(
        shutil, "which", lambda name: "/usr/bin/docker" if name == "docker" else None
    )
    monkeypatch.setattr(HostSafetySetup, "_may_use_docker", classmethod(lambda cls: True))
    assert HostSafetySetup._container_step() is None


def test_host_setup_on_a_strix_halo_keeps_swap_sysctls_and_explains_the_kernel(
    tmp_path, monkeypatch
):
    fake_machine(tmp_path, monkeypatch, kernel="6.8.0-31-generic")
    step = HostSafetySetup._strix_halo_step()
    assert step and "update the kernel" in step["name"] and "commands" not in step
    assert "grub" not in str(step).lower() and "reboot when it suits you" in step["manual"]
    fake_machine(tmp_path, monkeypatch, capability=1)
    step = HostSafetySetup._strix_halo_step()
    assert step and "CONFIG_HSA_AMD_SVM" in step["why"]
    fake_machine(tmp_path, monkeypatch)
    assert HostSafetySetup._strix_halo_step() is None
    # The GB10's swap step stays in the list on this platform; the rest are stubbed (no real probes).
    for name in (
        "_sysstat_step",
        "_oom_step",
        "_container_step",
        "_sandbox_step",
        "_wifi_step",
        "_network_retry_step",
    ):
        monkeypatch.setattr(HostSafetySetup, name, classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    monkeypatch.setattr(HostSafetySetup, "_swap_step", classmethod(lambda cls: {"name": "swap"}))
    fake_machine(tmp_path, monkeypatch, kernel="6.8.0-31-generic")
    names = [step["name"] for step in HostSafetySetup.steps()]
    assert names[0] == "swap" and "update the kernel" in names[1]


def test_device_groups_follow_kfd_then_sorted_render_nodes(monkeypatch, tmp_path):
    monkeypatch.setattr(gpu_platform, "DEVICE_ROOT", tmp_path)
    (tmp_path / "dri").mkdir()
    gids = {"kfd": 901, "renderD128": 902, "renderD129": 901, "renderD130": 903}
    for node in reversed(list(gids)[1:]):
        (tmp_path / "dri" / node).touch()
    original_stat = Path.stat

    def device_stat(path, **kwargs):
        if path.name in gids:
            return SimpleNamespace(st_gid=gids[path.name])
        return original_stat(path, **kwargs)

    monkeypatch.setattr(Path, "stat", device_stat)
    args = gpu_platform.gpu_docker_args(PLATFORM_STRIX_HALO_LINUX)
    assert [args[i + 1] for i, arg in enumerate(args) if arg == "--group-add"] == [
        "901",
        "902",
        "903",
    ]


def test_paged_plan_fits_the_measured_64_gib_page_pool():
    for sessions in (1, 10):
        count, pool_mb, context = gpu_platform.strix_paged_plan(
            64 * 2**30 / 1e9, sessions, 32768, 196608
        )
        assert 1 <= count <= sessions
        assert 131072 <= context <= (pool_mb // 4) * 64 <= 189824


def test_the_amd_facts_are_read_with_a_named_encoding(tmp_path: Path) -> None:
    """Tracker #2448: an AMD host reads its KFD, DRM and /proc files with warnings as errors."""
    (tmp_path / "kfd" / "0").mkdir(parents=True)
    (tmp_path / "kfd" / "0" / "properties").write_text(
        "gfx_target_version 110501\n", encoding="utf-8"
    )
    card = tmp_path / "drm" / "card0" / "device"
    card.mkdir(parents=True)
    (card / "vendor").write_text("0x1002\n", encoding="utf-8")
    (card / "mem_info_vram_total").write_text("1024\n", encoding="utf-8")
    (tmp_path / "meminfo").write_text("MemTotal: 2 kB\n", encoding="utf-8")
    code = (
        "import pathlib, sys, warnings; "
        "from dreamference.hardware import gpu_platform as g; "
        "root = pathlib.Path(sys.argv[1]); "
        "g.KFD_NODES_DIR, g.DRM_ROOT, g.MEMINFO_PATH = root / 'kfd', root / 'drm', root / 'meminfo'; "
        "warnings.simplefilter('error', EncodingWarning); "
        "assert g.kfd_properties('110501'); "
        "m = g.read_strix_memory(); "
        "assert (m.vram_total, m.mem_total) == (1024, 2048), m"
    )
    probe = subprocess.run(
        [sys.executable, "-X", "warn_default_encoding", "-c", code, str(tmp_path)],
        cwd=Path(__file__).resolve().parents[1],
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    assert probe.returncode == 0, probe.stderr


def test_meminfo_that_is_not_utf8_gives_zero_for_what_cannot_be_read(tmp_path, monkeypatch):
    fake_machine(tmp_path, monkeypatch)
    (tmp_path / "meminfo").write_bytes(b"MemTotal: 2 kB\nMemAvailable: \xff kB\n# \xff\n")
    memory = read_strix_memory()
    assert (memory.mem_total, memory.mem_available) == (2048, 0)
