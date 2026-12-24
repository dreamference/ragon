"""The embedding model on ONNX Runtime. Its libraries are the container image's, not the node's."""

from pathlib import Path

from . import limits


class OnnxEmbedder:
    """The real model, on the CPU."""

    def __init__(self, folder: Path) -> None:
        """Loads `model.onnx` and `tokenizer.json`."""
        import numpy
        import onnxruntime
        from tokenizers import Tokenizer

        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = limits.THREADS
        # An arena would keep the peak of the longest text for good.
        options.enable_cpu_mem_arena = False
        self.numpy = numpy
        self.session = onnxruntime.InferenceSession(
            str(folder / "model.onnx"), options, providers=["CPUExecutionProvider"]
        )
        self.tokenizer = Tokenizer.from_file(str(folder / "tokenizer.json"))
        self.tokenizer.no_truncation()
        self.tokenizer.no_padding()

    def tokens(self, text: str) -> list[int]:
        """The text's tokens."""
        return list(self.tokenizer.encode(text).ids)

    def vector(self, tokens: list[int]) -> list[float]:
        """The model's sentence embedding."""
        ids = self.numpy.array([tokens], dtype=self.numpy.int64)
        given = {"input_ids": ids, "attention_mask": self.numpy.ones_like(ids)}
        (found,) = self.session.run(["sentence_embedding"], given)
        return [float(value) for value in found[0]]
