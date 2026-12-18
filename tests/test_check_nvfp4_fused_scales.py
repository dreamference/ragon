"""scripts/check_nvfp4_fused_scales.py: fused-group global scale check on safetensors headers."""

from __future__ import annotations

import importlib.util
import json
import struct
import sys
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "check_nvfp4_fused_scales.py"
_SPEC = importlib.util.spec_from_file_location("check_nvfp4_fused_scales", SCRIPT)
assert _SPEC is not None and _SPEC.loader is not None
mod = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = mod
_SPEC.loader.exec_module(mod)

LAYER = "model.layers.0"
MLP = ("mlp.gate_proj", "mlp.up_proj")


def write_shard(path: Path, scalars: dict[str, float], extra: dict | None = None) -> None:
    """Write a safetensors file holding F32 scalars (plus any extra header entries)."""
    header: dict = {"__metadata__": {"format": "pt"}, **(extra or {})}
    data = b""
    for name, value in scalars.items():
        header[name] = {"dtype": "F32", "shape": [], "data_offsets": [len(data), len(data) + 4]}
        data += struct.pack("<f", value)
    raw = json.dumps(header).encode()
    path.write_bytes(struct.pack("<Q", len(raw)) + raw + data)


def names(layer: str, members: tuple[str, ...], scale: str = "weight_global_scale") -> list[str]:
    return [f"{layer}.{m}.{scale}" for m in members]


def test_read_scalars_skips_non_scalar_entries(tmp_path: Path) -> None:
    other = {"dtype": "F16", "shape": [], "data_offsets": [0, 2]}
    wide = {"dtype": "F32", "shape": [2], "data_offsets": [0, 8]}
    extra = {f"{LAYER}.mlp.up_proj.weight_global_scale": other, "x.input_global_scale": wide}
    write_shard(tmp_path / "a.safetensors", {"node-a.weight_global_scale": 2.0}, extra)
    assert mod.read_scalars(tmp_path) == {"node-a.weight_global_scale": 2.0}


def test_check_equal_group_is_harmonized() -> None:
    values = dict.fromkeys(names(LAYER, MLP), 0.5)
    assert mod.check(values) == (1, 0, [])


def test_check_reports_differing_and_partial_groups() -> None:
    gate, up = names(LAYER, MLP)
    checked, bad, lines = mod.check({gate: 1.0, up: 2.0})
    assert (checked, bad) == (1, 1)
    assert "ratio 2.000" in lines[0]
    checked, bad, lines = mod.check({gate: 1.0})
    assert (checked, bad) == (1, 1)
    assert "missing for part of the group" in lines[0]


def test_check_orders_layers_numerically_and_ignores_unknown() -> None:
    values = {f"model.layers.{i}.mlp.gate_proj.weight_global_scale": 1.0 for i in (10, 2)}
    values["model.layers.2.mlp.down_proj.weight_global_scale"] = 3.0
    checked, bad, lines = mod.check(values)
    assert (checked, bad) == (2, 2)
    assert lines[0].startswith("model.layers.2 ")
    assert mod.check({"embed.weight_global_scale": 1.0}) == (0, 0, [])


@pytest.mark.parametrize(
    ("scales", "code", "marker"),
    [
        ({names(LAYER, MLP)[0]: 1.0, names(LAYER, MLP)[1]: 1.0}, 0, "harmonized"),
        ({names(LAYER, MLP)[0]: 1.0, names(LAYER, MLP)[1]: 3.0}, 1, "1 of 1"),
        ({}, 2, "No compressed-tensors"),
        ({"node-a.weight_global_scale": 1.0}, 2, "none in a fused group"),
    ],
)
def test_main_exit_codes(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], scales: dict, code: int, marker: str
) -> None:
    write_shard(tmp_path / "m.safetensors", scales)
    assert mod.main([str(tmp_path)]) == code
    assert marker in capsys.readouterr().out


def test_main_usage_and_unreadable(tmp_path: Path, capsys: pytest.CaptureFixture[str]) -> None:
    assert mod.main([]) == 2
    (tmp_path / "bad.safetensors").write_bytes(b"\x01")
    assert mod.main([str(tmp_path)]) == 2
    assert "Cannot read" in capsys.readouterr().out
