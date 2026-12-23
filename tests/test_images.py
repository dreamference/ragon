"""Unit tests for the images the ask-evals harness draws for its own checks."""

from __future__ import annotations

import importlib
import sys
from pathlib import Path

import pytest
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts" / "ask_evals"))
images = importlib.import_module("askevals.images")


def test_every_kind_has_a_drawer():
    expected = {"blank", "noise", "page", "faint", "chart", "tiny", "truncated"}
    assert set(images.DRAWERS) == expected


def test_draw_returns_the_path_and_creates_parents(tmp_path):
    target = tmp_path / "node-a" / "deep" / "blank.png"
    result = images.draw("blank", target)
    assert result == target
    assert target.is_file()


def test_unknown_kind_raises_value_error(tmp_path):
    with pytest.raises(ValueError, match="unknown image kind 'nope'"):
        images.draw("nope", tmp_path / "x.png")


def test_blank_uses_the_spec_colour(tmp_path):
    path = images.draw("blank", tmp_path / "b.png", {"colour": [1, 2, 3]})
    with Image.open(path) as image:
        assert image.size == images.SIZE
        assert image.getpixel((0, 0)) == (1, 2, 3)


def test_blank_defaults_to_light_grey(tmp_path):
    path = images.draw("blank", tmp_path / "b.png")
    with Image.open(path) as image:
        assert image.getpixel((5, 5)) == (245, 245, 245)


def test_noise_is_seeded(tmp_path):
    first = images.draw("noise", tmp_path / "a.png", seed=7)
    second = images.draw("noise", tmp_path / "b.png", seed=7)
    other = images.draw("noise", tmp_path / "c.png", seed=8)
    assert first.read_bytes() == second.read_bytes()
    assert first.read_bytes() != other.read_bytes()


def test_tiny_is_one_pixel(tmp_path):
    path = images.draw("tiny", tmp_path / "t.png")
    with Image.open(path) as image:
        assert image.size == (1, 1)


def test_page_has_dark_ink_and_faint_has_almost_none(tmp_path):
    spec = {"name": "Widget", "price": "$5", "shop": "example.invalid", "lines": ["one", "two"]}
    page = images.draw("page", tmp_path / "p.png", spec)
    faint = images.draw("faint", tmp_path / "f.png", spec)
    with Image.open(page) as p, Image.open(faint) as f:
        assert p.size == f.size == images.SIZE
        assert p.convert("L").getextrema()[0] < 100
        assert f.convert("L").getextrema()[0] >= 250


def test_page_requires_name_and_price(tmp_path):
    with pytest.raises(KeyError):
        images.draw("page", tmp_path / "p.png", {"price": "$5"})


def test_chart_draws_bars_and_handles_all_zero_values(tmp_path):
    path = images.draw("chart", tmp_path / "c.png", {"bars": {"a": 0, "b": 0}})
    with Image.open(path) as image:
        assert image.size == images.SIZE
    default = images.draw("chart", tmp_path / "d.png")
    with Image.open(default) as image:
        assert (60, 110, 180) in {c for _, c in image.convert("RGB").getcolors(10**6)}


def test_truncated_cannot_be_opened_and_leaves_no_temp_file(tmp_path):
    path = images.draw("truncated", tmp_path / "t.png")
    assert path.stat().st_size == 64
    assert not (tmp_path / "t.full.png").exists()
    with pytest.raises(OSError), Image.open(path) as image:
        image.load()


def test_font_falls_back_to_default_without_system_fonts(monkeypatch):
    monkeypatch.setattr(images, "FONT_PATHS", ("/nonexistent/node-a.ttf",))
    assert images._font(12) is not None
