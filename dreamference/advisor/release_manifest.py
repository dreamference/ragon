"""The release's trusted model manifest digest (AD1 F6).

The digest is of the manifest `ModelStore.manifest_digest` computes for the checkpoint this release
installs. It is compiled in with the release, not read from the source that supplies the bytes, so a
source that lists other files or other hashes is refused before anything is downloaded. A checkpoint
update is a release change: the digest changes with it.
"""

from typing import Final

CHECKPOINT_REPO: Final[str] = "nvidia/GLM-5.3-Flash-NVFP4"
# The immutable commit of the checkpoint the digest below was computed from (2026-12-20: the
# manifest listed at this commit, 44 entries, recorded in tests/fixtures/advisor/release_manifest.json and hashed with `ModelStore.manifest_digest`, equals the
# digest). The source reads the listing and every file at this commit, never at the moving `main`, so
# the digest is bound to bytes that cannot change under it; a checkpoint update is a release change
# of both constants.
RELEASE_REVISION: Final[str] = "1d00738646cbb0c6d0a9eb403dac5f366f1473a7"

RELEASE_MANIFEST_DIGEST: Final[str] = (
    "93cef40c71a66910ca1ad1bb547b1a922941eaf52bf10336811e33ca9a6dc984"
)
