"""The GPU platforms a node can run on: how to name one, give a container its GPU, and size sessions.

Two platforms serve ragon-serve today: the NVIDIA GB10 (`gb10`, the default and the only one every
earlier release knew) and AMD Strix Halo on Linux (`strix-halo-linux`, gfx1151, ROCm/HIP). The
registry resolves one recipe key to a different image per platform; this module holds the rest of
what differs: the container's GPU arguments and the memory fit.

All memory here is in GB (10^9 bytes), as the engine's plan is: a 64 GiB carve-out is 68.7 GB.
"""

import contextlib
import os
import platform
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Final

PLATFORM_GB10: Final[str] = "gb10"
PLATFORM_STRIX_HALO_LINUX: Final[str] = "strix-halo-linux"
PLATFORMS: Final[tuple[str, ...]] = (PLATFORM_GB10, PLATFORM_STRIX_HALO_LINUX)
DEFAULT_PLATFORM: Final[str] = PLATFORM_GB10

# Overrides detection (a test, or a box whose probe has not landed); one of PLATFORMS.
PLATFORM_ENV: Final[str] = "DREAMFERENCE_PLATFORM"

GB10_GPU_ARGS: Final[tuple[str, ...]] = ("--gpus", "all")
DEVICE_ROOT: Final[Path] = Path("/dev")

# Hardware identity of a Strix Halo (Ryzen AI Max): its GPU on the PCI bus and the compute driver's
# topology naming gfx1151 (gfx_target_version 11.5.1 as 110501). Never a vendor string.
STRIX_HALO_PCI_VENDOR: Final[str] = "0x1002"
STRIX_HALO_PCI_DEVICE: Final[str] = "0x1586"
STRIX_HALO_GFX_TARGET: Final[str] = "110501"
KFD_GFX_KEY: Final[str] = "gfx_target_version"
KFD_CAPABILITY_KEY: Final[str] = "capability"
# KFD's HSA_CAP_SVMAPI_SUPPORTED bit: the kernel was built with CONFIG_HSA_AMD_SVM.
KFD_SVM_CAPABILITY: Final[int] = 0x08000000
PCI_DEVICES_DIR: Final[Path] = Path("/sys/bus/pci/devices")
KFD_NODES_DIR: Final[Path] = Path("/sys/class/kfd/kfd/topology/nodes")
DRM_ROOT: Final[Path] = Path("/sys/class/drm")
MEMINFO_PATH: Final[Path] = Path("/proc/meminfo")
# `sys.platform` of the box this runs on.
SYS_PLATFORM_LINUX: Final[str] = "linux"

# The memory rule of a Strix Halo node, in GB (10^9; a 64 GiB carve-out is 68.7 GB), from the
# measurement amd-linux-gpu-memory-1 made: the reserved carve-out ("VRAM", mem_info_vram_total) is
# the fast path, memory borrowed from system RAM is 4.5..7.3 % slower to decode, 29..32 % slower to
# prefill and loads 3-5x slower. So the node needs the weights, the drafter and the KV page pool in
# the carve-out, and Linux enough RAM beside it; it never silently borrows.
# No tier is given to a carve-out the start then refuses: strix_paged_plan fits one
# STRIX_MIN_CONTEXT session from 59.1 GB on (the weights, the drafter, the engine's reserve and 512
# pages), so every tier starts at 60 GB and the tiers differ only in the RAM left to Linux. A 64 GB
# machine cannot keep 16 GB beside that and stays a client until a smaller engine reserve is
# measured there.
STRIX_FULL_MIN_VRAM_GB: Final[float] = 60.0  # a 128 GB machine with 64 GiB reserved
STRIX_FULL_MIN_RAM_GB: Final[float] = 24.0
STRIX_ENTRY_MIN_VRAM_GB: Final[float] = 60.0  # the smallest carve-out one session fits in
STRIX_ENTRY_MIN_RAM_GB: Final[float] = 16.0
STRIX_CARVE_OUT_SETTING: Final[str] = (
    "UMA Frame Buffer Size / iGPU Memory / Variable Graphics Memory: set 64 GB on a 128 GB "
    "machine; a 64 GB machine cannot keep Linux 16 GB beside the 60 GB a node needs and runs as "
    "a client"
)
TIER_FULL: Final[str] = "full"
TIER_ENTRY: Final[str] = "entry"

# On a 64 GiB carve-out the engine saw 64.0 GB available, used 29.8 GB for weights
# and scratch, and kept a 4 GiB prefix store and a 16 GiB reserve. Round costs up.
STRIX_CARVE_OUT_MARGIN_GB: Final[float] = 4.8
STRIX_WEIGHTS_WORKSPACE_GB: Final[float] = 30.0
STRIX_SESSION_FIXED_GB: Final[float] = 0.6
STRIX_STORE_RESERVE_BYTES: Final[int] = 20 * 2**30
# One 64-token BF16 page costs 4 MiB plus 54 KiB overhead. Page zero is reserved.
STRIX_PAGE_BYTES: Final[int] = 4 * 2**20
STRIX_PAGE_OVERHEAD_BYTES: Final[int] = 54 * 2**10
STRIX_MIN_CONTEXT: Final[int] = 32768
# The smallest context any start may ask for, as the Admin catalogue's `maxContext` has it.
MIN_CONTEXT: Final[int] = 256
KV_PAGE_TOKENS: Final[int] = 64


@dataclass(frozen=True)
class StrixHaloMemory:
    """What a Strix Halo's memory is, read from sysfs and /proc, in bytes (0 when unreadable).

    Attributes:
        vram_total: The firmware's carve-out (`mem_info_vram_total`), the largest AMD card's.
        gtt_total: The GTT window of system RAM the GPU can map (`mem_info_gtt_total`).
        vram_used: `mem_info_vram_used` of that card.
        gtt_used: `mem_info_gtt_used` of that card.
        mem_total: `MemTotal`, the RAM Linux sees (not counting the carve-out).
        mem_available: `MemAvailable`.
    """

    vram_total: int = 0
    gtt_total: int = 0
    vram_used: int = 0
    gtt_used: int = 0
    mem_total: int = 0
    mem_available: int = 0

    @property
    def nominal_total(self) -> int:
        """The machine's memory: what Linux sees plus the carve-out."""
        return self.mem_total + self.vram_total


def _read_line(path: Path) -> str:
    """Reads one stripped line of a sysfs file, empty when it is missing."""
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()
    except OSError:
        return ""


def _read_bytes(path: Path) -> int | None:
    """Reads one integer from a sysfs file, None when it is missing or not a number."""
    try:
        return int(path.read_text(encoding="utf-8").strip())
    except (OSError, ValueError):
        return None


def strix_halo_on_pci() -> bool:
    """Looks for a Strix Halo's GPU (1002:1586) on the PCI bus, without a driver."""
    try:
        entries = list(PCI_DEVICES_DIR.iterdir())
    except OSError:
        return False
    return any(
        _read_line(entry / "vendor") == STRIX_HALO_PCI_VENDOR
        and _read_line(entry / "device") == STRIX_HALO_PCI_DEVICE
        for entry in entries
    )


def kfd_properties(target: str = STRIX_HALO_GFX_TARGET) -> dict[str, str] | None:
    """The properties of the first KFD topology node whose gfx_target_version is `target`.

    Returns:
        dict[str, str] | None: Key to value, or None when no node names the chip.
    """
    try:
        nodes = sorted(KFD_NODES_DIR.iterdir())
    except OSError:
        return None
    for node in nodes:
        found: dict[str, str] = {}
        try:
            lines = (node / "properties").read_text(encoding="utf-8", errors="replace").splitlines()
        except OSError:
            continue
        for line in lines:
            key, _, value = line.partition(" ")
            found[key] = value.strip()
        if found.get(KFD_GFX_KEY) == target:
            return found
    return None


def kfd_has_svm() -> bool | None:
    """Whether the Strix Halo's KFD node reports SVM (0x08000000); None when it cannot be read."""
    found = kfd_properties()
    if found is None or KFD_CAPABILITY_KEY not in found:
        return None
    try:
        return bool(int(found[KFD_CAPABILITY_KEY], 0) & KFD_SVM_CAPABILITY)
    except ValueError:
        return None


def _is_linux_host() -> bool:
    """Whether the active host platform is Linux."""
    return sys.platform == SYS_PLATFORM_LINUX


def detect_strix_halo() -> bool:
    """x86-64 Linux, 1002:1586 on the bus and a KFD node on gfx1151: from sysfs facts only."""
    return (
        _is_linux_host()
        and (os.uname().machine if hasattr(os, "uname") else platform.machine()).lower()
        in ("x86_64", "amd64")
        and strix_halo_on_pci()
        and kfd_properties() is not None
    )


def current_platform() -> str:
    """Names the platform this node runs on.

    The environment wins; then a Strix Halo found by its PCI id and KFD target means
    strix-halo-linux; everything else is the GB10, as before.

    Returns:
        str: One of PLATFORMS.

    Raises:
        ValueError: When the environment names a platform that does not exist.
    """
    named = os.environ.get(PLATFORM_ENV, "").strip()
    if named:
        if named not in PLATFORMS:
            raise ValueError(f"{PLATFORM_ENV}={named!r} is not one of {', '.join(PLATFORMS)}")
        return named
    if detect_strix_halo():
        return PLATFORM_STRIX_HALO_LINUX
    return DEFAULT_PLATFORM


def _strix_device_groups() -> list[str]:
    """Docker needs host device GIDs when the image's group database differs."""
    try:
        gids = [str((DEVICE_ROOT / "kfd").stat().st_gid)]
    except OSError:
        return ["video", "render"]
    for node in sorted((DEVICE_ROOT / "dri").glob("renderD*")):
        with contextlib.suppress(OSError):
            gids.append(str(node.stat().st_gid))
    return list(dict.fromkeys(gids))


def gpu_docker_args(platform: str | None = None) -> list[str]:
    """The `docker run` arguments that give a container the GPU, for a platform.

    Args:
        platform: One of PLATFORMS; None is the current one.

    Returns:
        list[str]: A fresh list.
    """
    platform = platform or current_platform()
    if platform == PLATFORM_STRIX_HALO_LINUX:
        return [
            "--device",
            "/dev/kfd",
            "--device",
            "/dev/dri",
            *(arg for gid in _strix_device_groups() for arg in ("--group-add", gid)),
            "--security-opt",
            "seccomp=unconfined",
            "--ipc=host",
            "--ulimit",
            "memlock=-1",
        ]
    return list(GB10_GPU_ARGS)


def read_strix_memory() -> StrixHaloMemory:
    """Reads the Strix Halo's memory: the largest AMD card's sysfs counters and /proc/meminfo."""
    best: dict[str, int] = {}
    with contextlib.suppress(OSError):
        for card in sorted(DRM_ROOT.glob("card[0-9]*/device")):
            if _read_line(card / "vendor") != STRIX_HALO_PCI_VENDOR:
                continue
            vram = _read_bytes(card / "mem_info_vram_total")
            if vram is None or vram <= best.get("vram_total", 0):
                continue
            best = {"vram_total": vram}
            for name in ("gtt_total", "vram_used", "gtt_used"):
                best[name] = _read_bytes(card / f"mem_info_{name}") or 0
    meminfo: dict[str, int] = {}
    with contextlib.suppress(OSError):
        for line in MEMINFO_PATH.read_text(encoding="utf-8").splitlines():
            key, _, rest = line.partition(":")
            if key in ("MemTotal", "MemAvailable") and rest.split():
                meminfo[key] = int(rest.split()[0]) * 1024
    return StrixHaloMemory(
        vram_total=best.get("vram_total", 0),
        gtt_total=best.get("gtt_total", 0),
        vram_used=best.get("vram_used", 0),
        gtt_used=best.get("gtt_used", 0),
        mem_total=meminfo.get("MemTotal", 0),
        mem_available=meminfo.get("MemAvailable", 0),
    )


def strix_memory_verdict(memory: StrixHaloMemory) -> tuple[str | None, str]:
    """Applies the memory rule: the node tier the carve-out and RAM allow, or a refusal.

    Returns:
        tuple[str | None, str]: (TIER_FULL, TIER_ENTRY or None when refused, the facts and, when
            refused, the actionable reason).
    """
    vram_gb = memory.vram_total / 1e9
    ram_gb = memory.mem_total / 1e9
    facts = (
        f"GPU carve-out {memory.vram_total / 2**30:.1f} GiB, GTT {memory.gtt_total / 2**30:.1f} GiB, "
        f"RAM seen by Linux {memory.mem_total / 2**30:.1f} GiB "
        f"(machine {memory.nominal_total / 2**30:.0f} GiB)"
    )
    if vram_gb >= STRIX_FULL_MIN_VRAM_GB and ram_gb >= STRIX_FULL_MIN_RAM_GB:
        return TIER_FULL, facts
    if vram_gb >= STRIX_ENTRY_MIN_VRAM_GB and ram_gb >= STRIX_ENTRY_MIN_RAM_GB:
        return TIER_ENTRY, f"{facts}: an entry node, fewer simultaneous conversations"
    setting = STRIX_CARVE_OUT_SETTING
    if vram_gb < STRIX_ENTRY_MIN_VRAM_GB:
        why = (
            f"the GPU carve-out is {vram_gb:.1f} GB, below the {STRIX_ENTRY_MIN_VRAM_GB:.0f} GB the "
            "model, its drafter, the engine's reserve and one session need; Ragon never silently "
            "runs from borrowed system RAM, which measured 29-32% slower to prefill, 4.5-7.3% "
            "slower to decode and 3-5x slower to load"
        )
    else:
        why = (
            f"the carve-out leaves Linux {ram_gb:.1f} GB of RAM, below the "
            f"{STRIX_ENTRY_MIN_RAM_GB:.0f} GB the system needs beside the GPU's memory "
            "(the carve-out is too large)"
        )
    return None, (
        f"{facts}: {why}. Set the firmware's {setting}. Ragon does not change firmware, "
        "the boot loader or kernel arguments."
    )


def kernel_meets_strix_floor(release: str) -> bool:
    """Whether a `uname -r` has AMD's two KFD fixes for gfx1151.

    The floors: 6.18.4 or later, Ubuntu 24.04's HWE kernel 6.17.0-19 or later (so 7.0 passes) and
    its OEM kernel 6.14.0-1018 or later.

    Args:
        release: The kernel release, e.g. `6.17.0-1029-nvidia` or `7.0.0-43-generic`.

    Returns:
        bool: True when the kernel is at or above a floor.
    """
    base, _, rest = release.partition("-")
    numbers = [
        int("".join(ch for ch in piece if ch.isdigit()) or 0) if piece[:1].isdigit() else 0
        for piece in base.split(".")[:3]
    ]
    major, minor, patch = [*numbers, 0, 0, 0][:3]
    abi_digits = ""
    for ch in rest:
        if not ch.isdigit():
            break
        abi_digits += ch
    abi = int(abi_digits) if abi_digits else 0
    if major != KERNEL_MAJOR:
        return major > KERNEL_MAJOR
    if minor >= KERNEL_ALL_FIXED_MINOR:
        return True
    floor = KERNEL_FLOORS.get(minor)
    return floor is not None and patch >= floor[0] and abi >= floor[1]


# 6.x minors with a floor: minor -> (patch, abi); 6.19 and later, and 7.x, pass. Minors without one
# (6.15, 6.16, below 6.14) are refused.
KERNEL_MAJOR: Final[int] = 6
KERNEL_ALL_FIXED_MINOR: Final[int] = 19
KERNEL_FLOORS: Final[dict[int, tuple[int, int]]] = {18: (4, 0), 17: (0, 19), 14: (0, 1018)}
STRIX_STUCK_GPU_MEMORY_BYTES: Final[int] = 8 * 2**30


def strix_stuck_gpu_memory(memory: StrixHaloMemory, engine_running: bool) -> str | None:
    """The pre-flight refusal of GPU memory a dead process still holds, None when the card is clean.

    Args:
        memory: The card's counters.
        engine_running: Whether a ragon-serve container or process is alive.

    Returns:
        str | None: The message with the exact figures, or None.
    """
    if engine_running:
        return None
    vram, gtt = memory.vram_used, memory.gtt_used
    if max(vram, gtt) <= STRIX_STUCK_GPU_MEMORY_BYTES:
        return None
    return (
        "GPU memory still held by a dead process; reboot needed "
        f"(mem_info_vram_used {vram} bytes = {vram / 2**30:.2f} GiB, "
        f"mem_info_gtt_used {gtt} bytes = {gtt / 2**30:.2f} GiB, "
        f"limit {STRIX_STUCK_GPU_MEMORY_BYTES // 2**30} GiB, no ragon-serve running)"
    )


def strix_usable_gpu_gb() -> float:
    """The GPU's reserved memory (`mem_info_vram_total`) in GB (10^9); 0.0 when no card reports it."""
    return read_strix_memory().vram_total / 1e9


def smallest_context() -> int:
    """The smallest context, in tokens, a start on this machine may ask for."""
    return STRIX_MIN_CONTEXT if current_platform() == PLATFORM_STRIX_HALO_LINUX else MIN_CONTEXT


def strix_paged_plan(
    vram_gb: float, recipe_sessions: int, recipe_pool_mb: int, recipe_context: int
) -> tuple[int, int, int]:
    """Sizes the paged-10 recipe to a carve-out: sessions, KV pool (MiB) and context.

    The pool is what the carve-out has left after the weights, the drafter, the workspace, the fixed
    part of each session and the engine's reserve, never more than the recipe's. The sessions keep
    the recipe's positions per session (its pool over its sessions) and drop to what the pool
    serves at that ratio; the context is cut to what the pool holds when one full-context session
    does not fit. Nothing here is hardcoded to 128 GB: the carve-out is the measured one.

    A start without the drafter is charged the same: the drafter's share of the fixed budget
    (STRIX_WEIGHTS_WORKSPACE_GB) was not measured on its own, so none of it is taken off. The plan
    is then only too careful, never too generous.

    Args:
        vram_gb: The measured `mem_info_vram_total`, in GB (10^9).
        recipe_sessions: The recipe's sessions.
        recipe_pool_mb: The recipe's `kv_pool_mb`.
        recipe_context: The recipe's context.

    Returns:
        tuple[int, int, int]: (sessions, pool MiB, context); sessions 0 when not even a
            STRIX_MIN_CONTEXT session fits.
    """
    available = int((vram_gb - STRIX_CARVE_OUT_MARGIN_GB - STRIX_WEIGHTS_WORKSPACE_GB) * 1e9)
    available -= STRIX_STORE_RESERVE_BYTES + STRIX_PAGE_BYTES
    recipe_pages = recipe_pool_mb * 2**20 // STRIX_PAGE_BYTES
    for sessions in range(max(recipe_sessions, 1), 0, -1):
        room = available - int(STRIX_SESSION_FIXED_GB * 1e9 * sessions)
        pages = min(recipe_pages, room // (STRIX_PAGE_BYTES + STRIX_PAGE_OVERHEAD_BYTES))
        if sessions > 1 and pages * recipe_sessions < sessions * recipe_pages:
            continue
        # The engine needs two growth pages beside one conversation in a shared pool.
        context = min(recipe_context, (pages - (2 if sessions > 1 else 0)) * KV_PAGE_TOKENS)
        if context >= STRIX_MIN_CONTEXT:
            return sessions, pages * STRIX_PAGE_BYTES // 2**20, context
    return 0, 0, 0


def platform_ragon_plan(
    recipe_sessions: int, recipe_pool_mb: int, recipe_context: int, platform: str | None = None
) -> tuple[int, int, int] | None:
    """The (sessions, pool MiB, context) the platform's memory allows, None where it does not cut.

    Returns:
        tuple[int, int, int] | None: None on the GB10 (its fit is the engine's plan); on
            strix-halo-linux the plan from the measured carve-out, sessions 0 meaning refuse.
    """
    platform = platform or current_platform()
    if platform != PLATFORM_STRIX_HALO_LINUX:
        return None
    return strix_paged_plan(strix_usable_gpu_gb(), recipe_sessions, recipe_pool_mb, recipe_context)
