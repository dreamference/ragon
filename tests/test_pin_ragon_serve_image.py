"""Tests for `scripts/pin_ragon_serve_image.py` (argument validation, repinning, idempotency, errors).

The script is a module, so it is loaded from its path: nothing in it reaches the network or Docker.
"""

import importlib.util
from pathlib import Path

import pytest

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "pin_ragon_serve_image.py"
COMMIT = "7014eb5d68c24d7551055a6594c162b21624be55"
COMMIT2 = "a" * 40
DIGEST = "sha256:1f2935ea4f12bdf90f3c96f14d2296feaf06dd2bf1bdfe60fe338e0855279ff3"
DIGEST2 = "sha256:" + "b" * 64


def load_module():
    """Returns the script as a module loaded from its path."""
    spec = importlib.util.spec_from_file_location("pin_ragon_serve_image", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


PIN = load_module()
OLD_COMMIT = "7014eb5d68c24d7551055a6594c162b21624be55"
OLD_DIGEST = "sha256:1f2935ea4f12bdf90f3c96f14d2296feaf06dd2bf1bdfe60fe338e0855279ff3"


def fake_registry() -> str:
    """Returns registry text shaped like `model_matrix_registry.py`'s pin block."""
    return (
        'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "' + OLD_COMMIT + '"\n'
        "QWEN38_RAGON_ENGINE_FEATURES: Final[tuple[str, ...]] = (\n"
        '    "kv-pages",\n    "lora-adapters",\n)\n'
        "QWEN38_RAGON_IMAGE: Final[str] = (\n"
        '    "ghcr.io/dreamference/ragon-serve@' + OLD_DIGEST + '"\n)\n'
        'QWEN38_RAGON_HIP_ENGINE_COMMIT: Final[str] = "' + "d" * 40 + '"\n'
        "QWEN38_RAGON_HIP_TELEMETRY: Final[bool] = False\n"
        "QWEN38_RAGON_HIP_IMAGE: Final[str] = (\n"
        '    "ghcr.io/dreamference/ragon-serve-hip@sha256:' + "c" * 64 + '"\n)\n'
    )


def test_repin_replaces_gb10_constants():
    text = PIN.repin(fake_registry(), COMMIT2, DIGEST2, ["kv-pages", "lora-adapters"])
    assert 'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "' + COMMIT2 + '"' in text
    assert "ghcr.io/dreamference/ragon-serve@" + DIGEST2 + '"' in text
    assert (
        'QWEN38_RAGON_ENGINE_FEATURES: Final[tuple[str, ...]] = ("kv-pages", "lora-adapters")'
        in text
    )
    assert "ghcr.io/dreamference/ragon-serve-hip@" in text


def test_repin_single_feature_keeps_trailing_comma():
    text = PIN.repin(fake_registry(), COMMIT2, DIGEST2, ["kv-pages"])
    assert 'QWEN38_RAGON_ENGINE_FEATURES: Final[tuple[str, ...]] = ("kv-pages",)' in text


def test_repin_is_idempotent():
    text = PIN.repin(fake_registry(), COMMIT2, DIGEST2, ["kv-pages", "lora-adapters"])
    assert PIN.repin(text, COMMIT2, DIGEST2, ["kv-pages", "lora-adapters"]) == text


def test_repin_strix_halo_replaces_only_the_hip_constants():
    text = PIN.repin(fake_registry(), COMMIT2, DIGEST2, [], platform="strix-halo-linux")
    assert "ghcr.io/dreamference/ragon-serve-hip@" + DIGEST2 + '"' in text
    assert "ghcr.io/dreamference/ragon-serve@" + OLD_DIGEST + '"' in text
    assert 'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "' + OLD_COMMIT + '"' in text
    assert 'QWEN38_RAGON_HIP_ENGINE_COMMIT: Final[str] = "' + COMMIT2 + '"' in text
    assert "QWEN38_RAGON_HIP_TELEMETRY: Final[bool] = False" in text
    text = PIN.repin(text, COMMIT2, DIGEST2, ["telemetry"], platform="strix-halo-linux")
    assert "QWEN38_RAGON_HIP_TELEMETRY: Final[bool] = True" in text
    assert '    "kv-pages",\n    "lora-adapters",\n)' in text


@pytest.mark.parametrize(
    "bad_commit, bad_digest",
    [
        ("7014EB5D68C24D7551055A6594C162B21624BE55", DIGEST),
        (COMMIT, "sha256:xyz"),
        (COMMIT, "sha512:" + "0" * 64),
        ("not-a-commit", DIGEST),
    ],
)
def test_repin_rejects_malformed_arguments(bad_commit, bad_digest):
    with pytest.raises(ValueError):
        PIN.repin(fake_registry(), bad_commit, bad_digest, [])


def test_repin_rejects_unknown_feature_and_platform():
    with pytest.raises(ValueError, match="unknown feature"):
        PIN.repin(fake_registry(), COMMIT, DIGEST, ["nope"])
    with pytest.raises(ValueError, match="unknown platform"):
        PIN.repin(fake_registry(), COMMIT, DIGEST, [], platform="gb30")


def test_repin_missing_pattern_raises():
    text = fake_registry().replace("QWEN38_RAGON_ENGINE_COMMIT", "SOMETHING_ELSE_COMMIT")
    with pytest.raises(ValueError, match="expected one match"):
        PIN.repin(text, COMMIT, DIGEST, [])
    with pytest.raises(ValueError, match="expected one match"):
        PIN.repin(fake_registry() * 2, COMMIT, DIGEST, [], platform="strix-halo-linux")


def test_main_writes_pin_and_check_only_diffs(tmp_path, capsys):
    registry = tmp_path / "registry.py"
    registry.write_text(fake_registry())
    assert PIN.main([COMMIT2, DIGEST2, "--registry", str(registry)]) == 0
    assert "✅ pinned" in capsys.readouterr().out
    text = registry.read_text()
    assert 'QWEN38_RAGON_ENGINE_COMMIT: Final[str] = "' + COMMIT2 + '"' in text
    assert "ghcr.io/dreamference/ragon-serve@" + DIGEST2 + '"' in text
    assert PIN.main([COMMIT2, DIGEST2, "--registry", str(registry), "--check"]) == 0
    out = capsys.readouterr().out
    assert "-QWEN38" not in out and "+QWEN38" not in out


def test_main_bad_argument_reports_and_returns_two(tmp_path, capsys):
    registry = tmp_path / "registry.py"
    registry.write_text(fake_registry())
    assert PIN.main(["bad-commit", DIGEST2, "--registry", str(registry)]) == 2
    assert "❌" in capsys.readouterr().err
    assert registry.read_text() == fake_registry()


def test_main_writes_the_registry_as_utf8_and_check_writes_nothing(tmp_path):
    registry = tmp_path / "registry.py"
    registry.write_text(fake_registry() + "# café ✅\n", encoding="utf-8")
    before = registry.read_bytes()
    args = [COMMIT2, DIGEST2, "--registry", str(registry)]
    assert PIN.main([*args, "--check"]) == 0
    assert registry.read_bytes() == before
    assert PIN.main(args) == 0
    after = registry.read_text(encoding="utf-8")
    assert COMMIT2 in after and DIGEST2 in after and OLD_COMMIT not in after
    assert after.endswith("# café ✅\n")
