"""The digest-pinned images of the opt-in enterprise sign-in suite, and the check that one is the pin.

`docker save` and `docker load` can drop an image's RepoDigest, so an image counts as the pin when
either its RepoDigests list the pinned digest, or its image ID equals the ID recorded for that
digest (`id` in `images.json`, or in the bundle's own `bundle.json` written by
`scripts/enterprise_auth_images.py save`). Anything else is refused.
"""

import json
import subprocess
from pathlib import Path

PINS_FILE = Path(__file__).parent / "fixtures" / "enterprise_auth" / "images.json"


def pins() -> dict[str, dict[str, str]]:
    """The pinned images by short name (`keycloak`, `openldap`)."""
    return json.loads(PINS_FILE.read_text(encoding="utf-8"))


def docker(*words: str) -> subprocess.CompletedProcess:
    """One docker command, output captured."""
    return subprocess.run(["docker", *words], capture_output=True, text=True, timeout=300)


def inspect(reference: str) -> dict | None:
    """`docker image inspect` of one reference as a dict, None when the image is absent."""
    answer = docker("image", "inspect", reference)
    if answer.returncode != 0:
        return None
    return json.loads(answer.stdout)[0]


def has_pinned_digest(image: dict, digest: str) -> bool:
    """Whether the image's RepoDigests name `digest`."""
    return any(item.endswith("@" + digest) for item in image.get("RepoDigests") or [])


def runnable(name: str, bundle_ids: dict[str, str] | None = None) -> str | None:
    """The reference to run for the pinned image `name`, or None when the pin is not here.

    The pinned reference itself when its digest is present; else an image of the recorded ID
    (`bundle_ids[digest]`, from a bundle's manifest) which the caller loaded from a bundle.
    """
    pin = pins()[name]
    image = inspect(pin["ref"])
    if image is not None and has_pinned_digest(image, pin["digest"]):
        return pin["ref"]
    recorded = (bundle_ids or {}).get(pin["digest"])
    if recorded:
        image = inspect(recorded)
        if image is not None and image.get("Id") == recorded:
            return recorded
    return None
