"""NVIDIA GB10 Hardware Manager & Compatibility Verification.

This module provides the HardwareManager class responsible for inspecting host physical
RAM via /proc/meminfo, identifying a GB10 by nvidia-smi or its PCI id, and evaluating
model memory budgets.
"""

import contextlib
import os
import platform
import shutil
import subprocess
from pathlib import Path
from typing import Final

from dreamference.hardware.gpu_platform import (
    PLATFORM_GB10,
    PLATFORM_STRIX_HALO_LINUX,
    current_platform,
    detect_strix_halo,
    read_strix_memory,
    strix_memory_verdict,
    strix_usable_gpu_gb,
)
from dreamference.hardware.hardware_telemetry import HardwareTelemetry
from dreamference.hardware.memory_metrics import MemoryMetrics
from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
from dreamference.hardware.model_spec import ModelSpec

# The GB10's GPU as the PCI bus lists it: the same chip in every GB10 machine (NVIDIA's DGX Spark
# and the seven partner boxes), so it identifies one before a driver is installed, when there is
# no `nvidia-smi` to ask. Read on an ASUS Ascent GX10 (`000f:01:00.0`, class 0x030000).
GB10_PCI_VENDOR: Final[str] = "0x10de"
GB10_PCI_DEVICE: Final[str] = "0x2e12"
MEMINFO_PATH: Final[str] = "/proc/meminfo"
NOT_AVAILABLE: Final[str] = "N/A"
GB10_NAME: Final[str] = "GB10"
MEMORY_FIELD_INDEX: Final[int] = 2
PCI_DEVICES_DIR: Final[str] = "/sys/bus/pci/devices"
DMI_DIR: Final[str] = "/sys/class/dmi/id"
# Present on DGX OS only; the partner boxes ship DGX OS too (HP and Lenovo also document plain
# Ubuntu 24.04), and on this ASUS it says `DGX_PLATFORM="GX10"` beside the DGX Spark's name.
DGX_RELEASE: Final[str] = "/etc/dgx-release"
OS_RELEASE: Final[str] = "/etc/os-release"


class HardwareManager:
    """Manager class for querying host system hardware specs and evaluating LLM memory compatibility."""

    @classmethod
    def get_system_memory(cls) -> MemoryMetrics:
        """Parses Linux /proc/meminfo to retrieve system RAM statistics in Gigabytes.

        Returns:
            MemoryMetrics: Dataclass containing total_gb, available_gb, and used_gb.
        """
        meminfo_path = MEMINFO_PATH
        if not Path(meminfo_path).exists():
            return MemoryMetrics(total_gb=0.0, available_gb=0.0, used_gb=0.0)
        total_kb, avail_kb = 0, 0
        with contextlib.suppress(Exception):
            with Path(meminfo_path).open(encoding="utf-8") as f:
                content = f.read()
            total_kb, avail_kb = cls._meminfo_kb(content)
        total_gb = round(total_kb / (1024 * 1024), 2)
        avail_gb = round(avail_kb / (1024 * 1024), 2)
        used_gb = round((total_kb - avail_kb) / (1024 * 1024), 2)
        return MemoryMetrics(total_gb=total_gb, available_gb=avail_gb, used_gb=used_gb)

    @staticmethod
    def _meminfo_kb(content: str) -> tuple[int, int]:
        """Returns MemTotal and MemAvailable in kB from the text of /proc/meminfo; 0 when absent."""
        total_kb, avail_kb = 0, 0
        for line in content.splitlines():
            if line.startswith("MemTotal:"):
                total_kb = int(line.split()[1])
            elif line.startswith("MemAvailable:"):
                avail_kb = int(line.split()[1])
        return total_kb, avail_kb

    @classmethod
    def detect_gb10_hardware(cls) -> HardwareTelemetry:
        """Detects GPU device info via `nvidia-smi` and checks system qualification for NVIDIA GB10 target specs.

        Returns:
            HardwareTelemetry: Dataclass containing GPU name, unified memory size, driver version, and architecture.
        """
        gpu_name, driver_version, vram_gb = cls._query_nvidia_smi()
        is_gb10 = False

        sys_mem = cls.get_system_memory()
        total_mem_gb = sys_mem.total_gb

        # Qualification: the GPU names itself GB10, or the GB10's PCI id is on the bus (a box whose
        # driver is not installed yet has no nvidia-smi). Nothing else qualifies: "Blackwell" also
        # names discrete cards (RTX PRO 6000 Blackwell), and a large x86 server has 100 GB of RAM.
        if GB10_NAME in gpu_name.upper():
            is_gb10 = True
        elif cls.gb10_on_pci():
            is_gb10 = True
            if gpu_name == NOT_AVAILABLE:
                gpu_name = "NVIDIA GB10 (no driver answering: nvidia-smi is missing or failed)"

        return HardwareTelemetry(
            is_gb10=is_gb10,
            gpu_name=gpu_name,
            driver_version=driver_version,
            total_unified_memory_gb=total_mem_gb,
            available_memory_gb=sys_mem.available_gb,
            used_memory_gb=sys_mem.used_gb,
            vram_gb=vram_gb,
            arch=os.uname().machine if hasattr(os, "uname") else platform.machine(),
            machine=cls.machine_name(),
            os_name=cls.os_name(),
        )

    @staticmethod
    def _parse_smi_line(line: str) -> tuple[str, str, float]:
        """Splits one nvidia-smi CSV line into GPU name, driver version and memory in GB."""
        fields = line.split(",")
        name = fields[0].strip()
        driver_version = fields[1].strip() if len(fields) > 1 else NOT_AVAILABLE
        vram_gb = 0.0
        if len(fields) > MEMORY_FIELD_INDEX:
            with contextlib.suppress(ValueError):
                vram_gb = round(float(fields[MEMORY_FIELD_INDEX].strip()) / 1024.0, 2)
        return name, driver_version, vram_gb

    @staticmethod
    def _query_nvidia_smi() -> tuple[str, str, float]:
        """Asks nvidia-smi for the first GPU's name, driver and memory; unknown values when it cannot answer."""
        unknown = (NOT_AVAILABLE, NOT_AVAILABLE, 0.0)
        if not shutil.which("nvidia-smi"):
            return unknown
        with contextlib.suppress(Exception):
            res = subprocess.run(
                [
                    "nvidia-smi",
                    "--query-gpu=name,driver_version,memory.total",
                    "--format=csv,noheader,nounits",
                ],
                capture_output=True,
                text=True,
                timeout=3,
            )
            if res.returncode == 0 and res.stdout.strip():
                return HardwareManager._parse_smi_line(res.stdout.strip().splitlines()[0])
        return unknown

    @classmethod
    def gb10_on_pci(cls) -> bool:
        """Looks for the GB10's GPU on the PCI bus, without a driver.

        Returns:
            bool: True if a device with the GB10's vendor and device id is present.
        """
        try:
            entries = [entry.name for entry in Path(PCI_DEVICES_DIR).iterdir()]
        except OSError:
            return False
        for entry in entries:
            device = Path(PCI_DEVICES_DIR) / entry
            if (
                cls._read_line(device / "vendor") == GB10_PCI_VENDOR
                and cls._read_line(device / "device") == GB10_PCI_DEVICE
            ):
                return True
        return False

    @classmethod
    def machine_name(cls) -> str:
        """The vendor's name for this machine, from the firmware's DMI tables.

        Every GB10 machine reports the same GPU, so this is the only reading that says whose box
        Ragon is running on (an ASUS says `ASUSTeK COMPUTER INC.` and `GX10`; NVIDIA's own is
        reported as `NVIDIA` and `NVIDIA_DGX_Spark`). It is shown, never matched on.

        Returns:
            str: Vendor and product joined, or whichever of the two exists; empty if neither.
        """
        vendor = cls._read_line(Path(DMI_DIR) / "sys_vendor")
        product = cls._read_line(Path(DMI_DIR) / "product_name")
        # "Dell Inc." and "Dell Pro Max ...": the product already names its maker.
        if product and vendor and product.lower().startswith(vendor.split()[0].lower()):
            return product
        return " ".join(part for part in (vendor, product) if part)

    @classmethod
    def os_name(cls) -> str:
        """The operating system, naming the DGX OS release where there is one.

        Returns:
            str: e.g. `DGX OS 7.5.0 (Ubuntu 24.04.4 LTS)` or `Ubuntu 24.04.4 LTS`; empty if
            neither file can be read.
        """
        ubuntu = cls._key_values(OS_RELEASE).get("PRETTY_NAME", "")
        dgx = cls._key_values(DGX_RELEASE)
        # The over-the-air version is the installed one; the build version is what the image
        # shipped with and stays put after updates.
        version = dgx.get("DGX_OTA_VERSION") or dgx.get("DGX_SWBUILD_VERSION")
        if version:
            return f"DGX OS {version} ({ubuntu})" if ubuntu else f"DGX OS {version}"
        return ubuntu

    @staticmethod
    def _read_line(path: str | Path) -> str:
        try:
            with Path(path).open(encoding="utf-8", errors="replace") as handle:
                return handle.readline().strip()
        except OSError:
            return ""

    @staticmethod
    def _key_values(path: str) -> dict[str, str]:
        """Reads a shell-style `KEY="value"` file such as /etc/os-release; empty if unreadable."""
        values: dict[str, str] = {}
        with (
            contextlib.suppress(OSError),
            Path(path).open(encoding="utf-8", errors="replace") as handle,
        ):
            for line in handle:
                key, sep, value = line.strip().partition("=")
                if sep and key and not key.startswith("#"):
                    values[key] = value.strip().strip('"').strip("'")
        return values

    @classmethod
    def check_model_compatibility(cls, model_key: str) -> tuple[bool, str]:
        """Validates if requested model fits local hardware unified memory budget.

        Args:
            model_key (str): Short model alias or repo name.

        Returns:
            Tuple[bool, str]: Tuple of (is_compatible, status_message).
        """
        spec = ModelMatrixRegistry.get_spec(model_key)
        if not spec:
            return True, f"Unknown model '{model_key}'. Make sure host has enough memory."

        platform = current_platform()
        if platform == PLATFORM_STRIX_HALO_LINUX:
            return cls._check_strix_compatibility(spec)

        hw = cls.detect_gb10_hardware()
        avail_mem = hw.total_unified_memory_gb or 128.0

        if not spec.compatible_with(platform):
            return (
                False,
                f"Model '{spec.name}' exceeds GB10 128GB unified memory budget ({spec.min_memory_gb} GB required).",
            )

        if avail_mem > 0 and spec.min_memory_gb > avail_mem * 0.95:
            return False, (
                f"Model '{spec.name}' requires {spec.min_memory_gb} GB, more than the "
                f"{avail_mem * 0.95:.1f} GB budget (95% of {avail_mem:.1f} GB unified memory)."
            )

        return True, f"✅ Compatible: {spec.name} ({spec.notes})"

    @classmethod
    def detect_platform(cls) -> str | None:
        """The node platform of this machine, from sysfs facts only; None for any other.

        A Strix Halo is x86-64 Linux with 1002:1586 on the bus and a KFD node on gfx1151; the
        GB10 keeps its own test (`detect_gb10_hardware`).

        Returns:
            str | None: PLATFORM_GB10, PLATFORM_STRIX_HALO_LINUX, or None.
        """
        if cls.detect_gb10_hardware().is_gb10:
            return PLATFORM_GB10
        if detect_strix_halo():
            return PLATFORM_STRIX_HALO_LINUX
        return None

    @classmethod
    def strix_memory_verdict(cls) -> tuple[bool, str]:
        """(node allowed, the facts and any refusal) for this Strix Halo's memory."""
        tier, message = strix_memory_verdict(read_strix_memory())
        return tier is not None, message

    @classmethod
    def _check_strix_compatibility(cls, spec: ModelSpec) -> tuple[bool, str]:
        """The compatibility check on strix-halo-linux: the GPU's measured usable memory, not 128 GB.

        Args:
            spec: The model's registry entry.

        Returns:
            Tuple[bool, str]: Tuple of (is_compatible, status_message).
        """
        if not spec.compatible_with(PLATFORM_STRIX_HALO_LINUX):
            return False, f"Model '{spec.name}' is not qualified on {PLATFORM_STRIX_HALO_LINUX}."
        usable_gb = strix_usable_gpu_gb()
        if usable_gb <= 0:
            return False, "No AMD GPU memory is reported (mem_info_vram_total); is amdgpu loaded?"
        if spec.min_memory_gb > usable_gb * 0.95:
            return False, (
                f"Model '{spec.name}' requires {spec.min_memory_gb} GB, more than the "
                f"{usable_gb * 0.95:.1f} GB budget (95% of {usable_gb:.1f} GB GPU-usable memory)."
            )
        return True, f"✅ Compatible: {spec.name} ({spec.notes})"

    @classmethod
    def check_speculative_compatibility(
        cls, main_model_key: str, draft_model_key: str
    ) -> tuple[bool, str]:
        """Validates combined memory budget for dual-model speculative decoding.

        Args:
            main_model_key (str): Main target LLM model key.
            draft_model_key (str): Speculative decoding draft model key.

        Returns:
            Tuple[bool, str]: Tuple of (is_compatible, status_message).
        """
        valid_main, msg_main = cls.check_model_compatibility(main_model_key)
        if not valid_main:
            return False, f"Main model error: {msg_main}"

        valid_draft, msg_draft = cls.check_model_compatibility(draft_model_key)
        if not valid_draft:
            return False, f"Draft model error: {msg_draft}"

        main_spec = ModelMatrixRegistry.get_spec(main_model_key)
        draft_spec = ModelMatrixRegistry.get_spec(draft_model_key)

        if main_spec and draft_spec:
            total_req = main_spec.min_memory_gb + draft_spec.min_memory_gb
            hw = cls.detect_gb10_hardware()
            avail_mem = hw.total_unified_memory_gb or 128.0
            if total_req > avail_mem * 0.95:
                return False, (
                    f"Combined memory requirement ({total_req:.1f} GB) exceeds the "
                    f"{avail_mem * 0.95:.1f} GB budget (95% of {avail_mem:.1f} GB unified memory)."
                )
            return (
                True,
                f"✅ Speculative Decoding Qualified: {main_spec.name} + {draft_spec.name} "
                f"(~{total_req:.1f} GB total memory)",
            )

        return (
            True,
            f"✅ Speculative decoding enabled for {main_model_key} with draft model {draft_model_key}",
        )
