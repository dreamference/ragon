"""The pin check of the opt-in suite's images: an image is the pin by digest or by recorded ID."""

import enterprise_images
import pytest
from enterprise_images import pins, runnable

DIGEST = pins()["openldap"]["digest"]
OTHER = "sha256:" + "0" * 64


def fake_docker(monkeypatch, images: dict[str, dict]):
    monkeypatch.setattr(enterprise_images, "inspect", lambda reference: images.get(reference))


def test_every_pin_is_a_reference_with_its_own_sha256_digest():
    for pin in pins().values():
        assert pin["ref"].endswith("@" + pin["digest"])
        assert len(pin["digest"]) == len("sha256:") + 64
        assert pin["licence"]


def test_the_pinned_reference_counts_when_its_digest_is_listed(monkeypatch):
    ref = pins()["openldap"]["ref"]
    fake_docker(monkeypatch, {ref: {"Id": OTHER, "RepoDigests": [f"osixia/openldap@{DIGEST}"]}})
    assert runnable("openldap") == ref


def test_a_tag_that_is_another_image_is_refused(monkeypatch):
    ref = pins()["openldap"]["ref"]
    fake_docker(monkeypatch, {ref: {"Id": OTHER, "RepoDigests": [f"osixia/openldap@{OTHER}"]}})
    assert runnable("openldap") is None


def test_a_loaded_image_that_lost_its_digest_counts_by_the_recorded_id(monkeypatch):
    recorded = "sha256:" + "1" * 64
    fake_docker(monkeypatch, {recorded: {"Id": recorded, "RepoDigests": []}})
    assert runnable("openldap", {DIGEST: recorded}) == recorded


@pytest.mark.parametrize("found", [None, {"Id": OTHER, "RepoDigests": []}])
def test_a_recorded_id_that_is_not_here_or_differs_is_refused(monkeypatch, found):
    recorded = "sha256:" + "1" * 64
    fake_docker(monkeypatch, {recorded: found} if found else {})
    assert runnable("openldap", {DIGEST: recorded}) is None
