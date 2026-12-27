"""Serves the model in the folder given, inside the service's own container."""

import sys
from pathlib import Path

from .embedding_service import EmbeddingService
from .limits import PORT
from .onnx_embedder import OnnxEmbedder

if __name__ == "__main__":
    # In its own container every address is the container's; the host publishes loopback only.
    EmbeddingService(OnnxEmbedder(Path(sys.argv[1]))).server("0.0.0.0", PORT).serve_forever()
