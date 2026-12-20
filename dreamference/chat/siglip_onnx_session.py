"""The part of an ONNX Runtime session the SigLIP backend uses (NODE_SIDECARS SC7)."""

from typing import Protocol


class OnnxSession(Protocol):
    """The part of an ONNX Runtime `InferenceSession` the backend uses."""

    def get_inputs(self) -> list:
        """The model's inputs."""

    def run(self, output_names: list[str] | None, input_feed: dict) -> list:
        """Runs the model."""
