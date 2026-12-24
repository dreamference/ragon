"""The real SigLIP backend: a text and a vision ONNX model on the CPU, plus a tokenizer (NODE_SIDECARS SC7)."""

from typing import Final

from dreamference.chat.siglip_onnx_session import OnnxSession
from dreamference.chat.siglip_preprocess import normalize, preprocess_image
from dreamference.chat.siglip_token_ids import TokenIds
from dreamference.chat.siglip_tokenizer_adapter import TokenizerAdapter

TEXT_LENGTH: Final[int] = 64
CPU_PROVIDER: Final[str] = "CPUExecutionProvider"
POOLED_OUTPUT: Final[str] = "pooler_output"
# (batch, width); an output with more has the sequence between them.
POOLED_NDIM: Final[int] = 2


def _pooled(session: OnnxSession, feed: dict) -> object:
    """One row per input: `pooler_output` by name, as the Rust embedder reads it, else the first output.

    An export with only `last_hidden_state` (batch, seq, width) gives the mean over its sequence. The
    models Ragon ships name `pooler_output`; the mean is not the same vector as that one.
    """
    outputs = session.run(None, feed)
    names = [o.name for o in session.get_outputs()] if hasattr(session, "get_outputs") else []
    if POOLED_OUTPUT in names:
        return outputs[names.index(POOLED_OUTPUT)]
    return outputs[0].mean(axis=1) if outputs[0].ndim > POOLED_NDIM else outputs[0]


class OnnxSiglipBackend:
    """The real backend: a text and a vision ONNX model on the CPU, plus a tokenizer."""

    def __init__(
        self,
        text_session: OnnxSession,
        vision_session: OnnxSession,
        tokenizer: TokenIds,
        model_id: str,
    ):
        """Stores the loaded parts.

        Args:
            text_session (OnnxSession): An ONNX Runtime session of the text tower.
            vision_session (OnnxSession): An ONNX Runtime session of the vision tower.
            tokenizer (TokenIds): Has ``encode(text) -> list[int]``; padded here to 64 ids.
            model_id (str): The name echoed in responses.
        """
        self.text_session = text_session
        self.vision_session = vision_session
        self.tokenizer = tokenizer
        self.model_id = model_id

    @classmethod
    def load(
        cls, text_model: str, vision_model: str, tokenizer_json: str, model_id: str
    ) -> "OnnxSiglipBackend":
        """Opens the model files with the CPU provider only.

        Args:
            text_model (str): Path of the text tower ``.onnx``.
            vision_model (str): Path of the vision tower ``.onnx``.
            tokenizer_json (str): Path of the tokenizer's ``tokenizer.json``.
            model_id (str): The name echoed in responses.

        Returns:
            OnnxSiglipBackend: Ready to embed.
        """
        import onnxruntime
        from tokenizers import Tokenizer

        providers = [CPU_PROVIDER]
        tokenizer = Tokenizer.from_file(tokenizer_json)
        return cls(
            onnxruntime.InferenceSession(text_model, providers=providers),
            onnxruntime.InferenceSession(vision_model, providers=providers),
            TokenizerAdapter(tokenizer),
            model_id,
        )

    def _ids(self, text: str) -> list[int]:
        """Token ids of one text, cut or padded to the model's length."""
        ids = list(self.tokenizer.encode(text.lower()))[:TEXT_LENGTH]
        return ids + [1] * (TEXT_LENGTH - len(ids))

    def embed_texts(self, texts: list[str]) -> list[list[float]]:
        """Embeds texts through the text tower."""
        import numpy as np

        batch = np.asarray([self._ids(t) for t in texts], dtype=np.int64)
        name = self.text_session.get_inputs()[0].name
        out = _pooled(self.text_session, {name: batch})
        return [normalize([float(x) for x in row]) for row in out]  # type: ignore[attr-defined]

    def embed_images(self, images: list[bytes]) -> list[list[float]]:
        """Embeds images through the vision tower."""
        import numpy as np

        batch = np.stack([preprocess_image(i) for i in images]).astype(np.float32)
        name = self.vision_session.get_inputs()[0].name
        out = _pooled(self.vision_session, {name: batch})
        return [normalize([float(x) for x in row]) for row in out]  # type: ignore[attr-defined]
