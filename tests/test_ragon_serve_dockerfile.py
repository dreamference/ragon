"""The ragon-serve image carries the shared libraries the engine's image input links."""

from pathlib import Path

import pytest

DOCKERFILE = Path(__file__).resolve().parents[1] / "docker" / "ragon-serve" / "Dockerfile"


def test_image_installs_the_vision_decoder_libraries():
    text = DOCKERFILE.read_text(encoding="utf-8")
    for package in ("libpng16-16t64", "libwebp7", "libjpeg-turbo8"):
        assert f"        {package} \\\n" in text


@pytest.mark.xfail(strict=True, reason="bug #5503: the HIP Dockerfile denies its grammar library")
def test_hip_image_documents_its_statically_linked_grammar():
    hip = DOCKERFILE.parent.parent / "ragon-serve-hip" / "Dockerfile"
    text = hip.read_text(encoding="utf-8")
    assert "no grammar library" not in text
    assert "XGrammar is linked statically" in text
