"""The voice sidecar's C++ sources agree with its shipping descriptor.

The C++ cannot be built here (whisper, ffmpeg, Windows), so the values the supervisor relies on
are read from the source text and compared with ragon-rs/supervisor/sidecars/voice.json.
"""

import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "sidecars" / "voice"
DESCRIPTOR = json.loads((ROOT / "ragon-rs" / "supervisor" / "sidecars" / "voice.json").read_text())


def _text(name: str) -> str:
    return (SRC / name).read_text(encoding="utf-8")


def test_gpu_reserve_in_source_equals_the_descriptor_reserve():
    m = re.search(r"gpu_reserve_mib\s*=\s*(\d+)", _text("inference.hpp"))
    assert m, "Inference::gpu_reserve_mib not found"
    assert int(m.group(1)) == DESCRIPTOR["gpu"]["vram_reserve_mb"]


def test_default_port_equals_the_descriptor_port():
    m = re.search(r"int\s+port\s*=\s*(\d+)\s*;", _text("service.cpp"))
    assert m, "default port not found"
    assert int(m.group(1)) == DESCRIPTOR["ports"][0]["port"]


def test_health_route_and_model_file_match_the_descriptor():
    service = _text("service.cpp")
    assert f'server.Get("{DESCRIPTOR["health"]["path"]}"' in service
    model = DESCRIPTOR["args"][DESCRIPTOR["args"].index("--model") + 1].rsplit("/", 1)[1]
    assert f'"{model}"' in service
    assert model in _text("build.ps1")


def test_every_flag_in_the_descriptor_args_is_parsed_by_the_service():
    service = _text("service.cpp")
    flags = [a for a in DESCRIPTOR["args"] if a.startswith("--")]
    assert flags == ["--port", "--model", "--data", "--device"]
    for flag in flags:
        assert f'key == "{flag}"' in service


def test_device_values_the_supervisor_places_are_accepted_by_the_service():
    # The supervisor substitutes {gpu_device} with `auto` (granted) or `cpu` (denied).
    m = re.search(
        r'key == "--device" && \(value == "(\w+)" \|\| value == "(\w+)"\)', _text("service.cpp")
    )
    assert m
    assert {m.group(1), m.group(2)} == {"auto", "cpu"}
