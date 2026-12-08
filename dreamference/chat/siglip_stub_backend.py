"""A deterministic stand-in SigLIP backend (NODE_SIDECARS SC7)."""

from typing import Final

from dreamference.chat.siglip_preprocess import normalize


class StubSiglipBackend:
    """A deterministic stand-in (for tests and for a node without the model files)."""

    model_id = "stub-siglip"
    DIM: Final[int] = 8

    def _vector(self, seed: bytes) -> list[float]:
        """A fixed unit vector derived from the bytes."""
        import hashlib

        digest = hashlib.sha256(seed).digest()
        return normalize([digest[i] - 127.5 for i in range(self.DIM)])

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """One vector per text."""
        return [self._vector(t.encode()) for t in texts]

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """One vector per image."""
        return [self._vector(i) for i in images]
