"""The release's trusted model manifest digest (AD1 F6).

The digest is of the manifest `ModelStore.manifest_digest` computes for the checkpoint this release
installs. It is compiled in with the release, not read from the source that supplies the bytes, so a
source that lists other files or other hashes is refused before anything is downloaded. A checkpoint
update is a release change: the digest changes with it.
"""

from typing import Final

RELEASE_MANIFEST_DIGEST: Final[str] = "680bf1baf025a4c96846f361f90f06d0239f32cd7a47d26eb515d098f84dc7b3"
