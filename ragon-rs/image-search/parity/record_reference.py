"""Records the fixed set and the Linux reference ranking for the Q26 image search bar (W5).

The bar: the native embedder's top 10 of each query's candidates overlaps the Linux sidecar's top 10
by at least 90 % on a fixed set. The Linux sidecar's embedder is Infinity's torch engine running
`google/siglip-base-patch16-224` through transformers, so the reference is that model, through the
same processor (text padded to 64, images 224 px), ranked by cosine as the funnel ranks.

    python record_reference.py collect <dir> [--searxng http://127.0.0.1:8888]   # candidates + thumbnails
    python record_reference.py rank <dir>                                        # reference top 10s

`collect` asks a SearXNG for each query's images and keeps up to 30 thumbnails per query as files;
`rank` adds `reference_top10` (thumbnail indices, best first) to `<dir>/manifest.json`. The Rust
test `parity::tests` (feature `onnx`, `RAGON_IMAGE_PARITY_DIR=<dir>`) reads the same manifest.
"""

from __future__ import annotations

import argparse
import json
import sys
import urllib.parse
import urllib.request
from pathlib import Path

QUERIES = [
    "a red bicycle",
    "golden retriever puppy",
    "eiffel tower at night",
    "bowl of ramen",
    "snowy mountain lake",
    "vintage typewriter",
    "monarch butterfly",
    "city skyline at sunset",
    "sailboat on the ocean",
    "chocolate cake",
    "lighthouse on a cliff",
    "electric guitar",
    "hot air balloons",
    "tabby cat sleeping",
    "wind turbines",
    "old steam locomotive",
    "sunflower field",
    "astronaut in space",
    "japanese garden",
    "espresso cup",
]
POOL = 30
TOP = 10
RANK = "rank"
MODEL = "google/siglip-base-patch16-224"
THUMB_MAX_BYTES = 512 * 1024
IMAGE_MAGIC = (b"\xff\xd8\xff", b"\x89PN", b"GIF", b"RIF")


def say(line: str) -> None:
    """Progress on stderr."""
    sys.stderr.write(line + "\n")


def fetch_thumbnail(searxng: str, result: dict) -> bytes | None:
    """One result's thumbnail (an image under the cap), or None."""
    source = urllib.parse.urljoin(
        searxng.rstrip("/") + "/", result.get("thumbnail_src") or result.get("img_src") or ""
    )
    if not source.startswith("http"):
        return None
    try:
        request = urllib.request.Request(source, headers={"User-Agent": "ragon-image-search/1.0"})
        with urllib.request.urlopen(request, timeout=10) as response:
            payload = response.read(THUMB_MAX_BYTES + 1)
    except OSError:
        return None
    if len(payload) > THUMB_MAX_BYTES or payload[:3] not in IMAGE_MAGIC:
        return None
    return payload


def collect(out: Path, searxng: str) -> None:
    """Keeps up to 30 thumbnails per query, as SearXNG lists them, and writes the manifest."""
    out.mkdir(parents=True, exist_ok=True)
    entries = []
    for qi, query in enumerate(QUERIES):
        url = f"{searxng.rstrip('/')}/search?" + urllib.parse.urlencode(
            {"q": query, "categories": "images", "format": "json"}
        )
        with urllib.request.urlopen(url, timeout=30) as response:
            results = json.load(response).get("results", [])
        thumbs = []
        for result in results:
            if len(thumbs) >= POOL:
                break
            payload = fetch_thumbnail(searxng, result)
            if payload is None:
                continue
            name = f"q{qi:02d}-{len(thumbs):02d}.img"
            (out / name).write_bytes(payload)
            thumbs.append(name)
        entries.append({"query": query, "thumbnails": thumbs})
        say(f"{query}: {len(thumbs)}")
    (out / "manifest.json").write_text(json.dumps({"model": MODEL, "queries": entries}, indent=1))


def rank(out: Path, tokenizer_json: Path | None = None) -> None:
    """Adds the reference model's top 10 per query to the manifest."""
    import io

    import torch
    from PIL import Image
    from transformers import AutoImageProcessor, AutoModel, AutoProcessor, PreTrainedTokenizerFast

    manifest = json.loads((out / "manifest.json").read_text())
    model = AutoModel.from_pretrained(MODEL).eval()
    try:
        processor = AutoProcessor.from_pretrained(MODEL)
        image_processor = tokenizer = None
    except ImportError:
        if tokenizer_json is None:
            raise
        image_processor = AutoImageProcessor.from_pretrained(MODEL)
        tokenizer = PreTrainedTokenizerFast(
            tokenizer_file=str(tokenizer_json),
            eos_token="</s>",
            pad_token="</s>",
            unk_token="<unk>",
            model_max_length=64,
            model_input_names=["input_ids"],
        )
        processor = None
    torch.set_num_threads(4)
    for entry in manifest["queries"]:
        images, kept = [], []
        for i, name in enumerate(entry["thumbnails"]):
            try:
                images.append(Image.open(io.BytesIO((out / name).read_bytes())).convert("RGB"))
                kept.append(i)
            except Exception:  # noqa: BLE001 - an undecodable thumbnail ranks last, as in the funnel
                continue
        with torch.no_grad():
            if processor is not None:
                text = processor(
                    text=[entry["query"]],
                    padding="max_length",
                    truncation=True,
                    max_length=64,
                    return_tensors="pt",
                )
                pixels = processor(images=images, return_tensors="pt")
            else:
                text = tokenizer(
                    [entry["query"].lower()],
                    padding="max_length",
                    truncation=True,
                    max_length=64,
                    return_tensors="pt",
                )
                pixels = image_processor(images=images, return_tensors="pt")
            t_out = model.get_text_features(input_ids=text["input_ids"])
            v_out = model.get_image_features(pixel_values=pixels["pixel_values"])
            t = getattr(t_out, "pooler_output", t_out)
            v = getattr(v_out, "pooler_output", v_out)
        t = torch.nn.functional.normalize(t, dim=-1)
        v = torch.nn.functional.normalize(v, dim=-1)
        scores = (v @ t.T).squeeze(-1).tolist()
        order = sorted(range(len(kept)), key=lambda j: -scores[j])
        entry["reference_top10"] = [kept[j] for j in order[:TOP]]
        say(f"{entry['query']}: {entry['reference_top10']}")
    (out / "manifest.json").write_text(json.dumps(manifest, indent=1))


def main() -> None:
    """`collect <dir> [--searxng URL]` or `rank <dir> [--tokenizer-json PATH]`."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)
    collecting = sub.add_parser("collect")
    collecting.add_argument("dir", type=Path)
    collecting.add_argument("--searxng", default="http://127.0.0.1:8888")
    ranking = sub.add_parser(RANK)
    ranking.add_argument("dir", type=Path)
    ranking.add_argument("--tokenizer-json", type=Path, default=None)
    args = parser.parse_args()
    if args.command == RANK:
        rank(args.dir, args.tokenizer_json)
    else:
        collect(args.dir, args.searxng)


if __name__ == "__main__":
    main()
