"""The backend interface of the SigLIP embedder (NODE_SIDECARS SC7)."""

from typing import Protocol


class SiglipBackend(Protocol):
    """Turns texts or image bytes into vectors."""

    model_id: str

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """One unit-length vector per text, in order."""

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """One unit-length vector per image, in order."""
