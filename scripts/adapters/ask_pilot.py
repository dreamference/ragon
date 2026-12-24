"""Count Ask SFT tokens, capture served parity probes, or run the first bounded LoRA pilot."""

import argparse
import hashlib
import json
import math
import os
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path
from tempfile import TemporaryDirectory

from transformers import AutoTokenizer

from scripts.adapters.ask_checkpoint import REVISION

PARITY_TOP = 3
PARITY_ATOL = 0.2
MIN_FREE_GIB = 80
RESERVE_GIB = 16
PSI_LIMIT = 10
CGROUP_LIMIT_GIB = 90
UNLIMITED = "max"
NO_SWAP = "0"
COUNT = "count"
CAPTURE = "capture"
CUDA = "cuda"
BASE = "RadixArk/Qwen3.8-27B-NVFP4"
TARGETS = ["q_proj", "k_proj", "v_proj", "o_proj"]
LOCALES = ("en", "ar", "ja")
KINDS = ("answer", "clarify", "propose")


def rows(path):
    """Stream generated conversations from one corpus split."""
    with path.open(encoding="utf-8") as handle:
        for line in handle:
            yield json.loads(line)


def encode(tokenizer, messages):
    # The generation prompt contains the empty thinking block used by Ask. Only the final
    # assistant JSON and end-of-message token contribute to loss, including on follow-ups.
    """Tokenize the generation prompt and the supervised suffix separately."""
    prefix = tokenizer.apply_chat_template(
        messages[:-1], tokenize=False, add_generation_prompt=True, enable_thinking=False
    )
    prompt = tokenizer.encode(prefix, add_special_tokens=False)
    target = tokenizer.encode(messages[-1]["content"] + "<|im_end|>", add_special_tokens=False)
    return prompt, target


def probes(tokenizer, path):
    """Teacher-force three positions for each selected language and reply kind."""
    examples = {}
    for row in rows(path):
        examples.setdefault((row["locale"], row["kind"]), row["messages"])
    for locale in LOCALES:
        for kind in KINDS:
            prompt, target = encode(tokenizer, examples[locale, kind])
            for offset in (0, 5, len(target) // 2):
                yield prompt + target[:offset]


def capture(tokenizer, train_file, port, output):
    """Save served next-token log probabilities for comparison before training."""
    if output.exists():
        raise FileExistsError(output)
    records = []
    for ids in probes(tokenizer, train_file):
        body = {"model": BASE, "prompt": ids, "max_tokens": 1, "temperature": 0, "logprobs": 5}
        req = urllib.request.Request(
            f"http://localhost:{port}/v1/completions",
            data=json.dumps(body).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(req, timeout=30) as response:
            result = json.load(response)
        if result["model"] != BASE:
            raise ValueError("the reference must come from the served base")
        logs = result["choices"][0]["logprobs"]
        records.append({"ids": ids, "top": logs["top_logprobs"][0], "chosen": logs["tokens"][0]})
    with output.open("x", encoding="utf-8") as handle:
        json.dump({"model": BASE, "revision": REVISION, "records": records}, handle)


def _compare_top(index, record, text, scores):
    worst = 0.0
    if record["chosen"] != text[0] or len(record["top"]) < PARITY_TOP:
        raise ValueError(f"parity probe {index}: argmax disagrees or reference is incomplete")
    for word, reference in sorted(record["top"].items(), key=lambda p: -p[1])[:PARITY_TOP]:
        if word not in text or not math.isfinite(reference):
            raise ValueError(f"parity probe {index}: top token missing")
        error = abs(float(scores[text.index(word)]) - reference)
        if not math.isfinite(error) or error > PARITY_ATOL:
            raise ValueError(f"parity probe {index}: normalized logit differs by {error:.3f} nats")
        worst = max(worst, error)
    return worst


def parity(model, tokenizer, records, expected):
    """Check the untrained model against the identical served token prefixes."""
    import torch

    if [r["ids"] for r in records] != list(expected):
        raise ValueError("reference prompts differ from this corpus and tokenizer")
    worst = 0.0
    model.eval()
    with torch.no_grad():
        for index, record in enumerate(records):
            ids = torch.tensor([record["ids"]], device=model.device)
            logits = model(input_ids=ids, use_cache=False, logits_to_keep=1).logits[0, -1].float()
            scores, tokens = logits.log_softmax(-1).topk(64)
            text = [
                tokenizer.decode([t], clean_up_tokenization_spaces=False) for t in tokens.tolist()
            ]
            worst = max(worst, _compare_top(index, record, text, scores))
    return worst


def optimize(base, tokenizer, training, validation, steps, output):
    """Train and export a rank-eight adapter and record pilot throughput and loss."""
    import torch
    from peft import LoraConfig, get_peft_model, get_peft_model_state_dict
    from safetensors.torch import save_file

    torch.manual_seed(19011)
    model = get_peft_model(
        base,
        LoraConfig(
            task_type="CAUSAL_LM",
            r=8,
            lora_alpha=16,
            target_modules=TARGETS,
            lora_dropout=0.05,
            bias="none",
        ),
    )
    model.gradient_checkpointing_enable(gradient_checkpointing_kwargs={"use_reentrant": False})
    optimizer = torch.optim.AdamW((p for p in model.parameters() if p.requires_grad), lr=0.0001)
    model.config.use_cache = False

    def loss(messages):
        prefix, answer = encode(tokenizer, messages)
        tokens = prefix + answer
        ids = torch.tensor([tokens], device=model.device)
        labels = torch.tensor([[-100] * len(prefix) + answer], device=model.device)
        return model(input_ids=ids, labels=labels, use_cache=False).loss, len(tokens)

    def evaluate():
        model.eval()
        with torch.no_grad():
            return sum(float(loss(m)[0]) for m in validation) / len(validation)

    before = evaluate()
    model.train()
    elapsed = time.monotonic()
    count = 0
    for i, messages in enumerate(training[:steps], 1):
        optimizer.zero_grad(set_to_none=True)
        objective, tokens = loss(messages)
        if not math.isfinite(float(objective.detach())):
            raise ValueError(f"non-finite loss at step {i}")
        objective.backward()
        torch.nn.utils.clip_grad_norm_(model.parameters(), 1.0, error_if_nonfinite=True)
        optimizer.step()
        count += tokens
        sys.stdout.write(
            json.dumps({"step": i, "loss": float(objective.detach()), "sequence_tokens": count})
            + "\n"
        )
        sys.stdout.flush()
    if base.device.type == CUDA:
        torch.cuda.synchronize()
    duration = time.monotonic() - elapsed
    after = evaluate()
    if not all(map(math.isfinite, (before, after))):
        raise ValueError("validation loss is non-finite")
    weights = {
        k: v.detach().to(device="cpu", dtype=torch.bfloat16).contiguous()
        for k, v in get_peft_model_state_dict(model).items()
    }
    if not any(k.endswith("lora_B.weight") and v.count_nonzero() for k, v in weights.items()):
        raise ValueError("no nonzero adapter update")
    config = model.peft_config["default"]
    config.base_model_name_or_path = BASE
    config.inference_mode = True
    config.save_pretrained(output)
    save_file(weights, output / "adapter_model.safetensors", metadata={"format": "pt"})
    return {
        "steps": min(len(training), steps),
        "sequence_tokens": count,
        "step_seconds": duration,
        "tokens_per_second": count / duration,
        "validation_loss_before": before,
        "validation_loss_after": after,
    }


def memory():
    """Read available unified memory and kernel stall pressure."""
    available = (
        int(Path("/proc/meminfo").read_text().split("MemAvailable:", 1)[1].split()[0]) / 1024**2
    )
    pressure = float(Path("/proc/pressure/memory").read_text().split("avg10=", 1)[1].split()[0])
    return available, pressure


def guard():
    # Bound this process alone. Driver-pinned unified memory also needs host-level observation.
    """Require a bounded, idle training host and watch pressure throughout the run."""
    relative = Path("/proc/self/cgroup").read_text().strip().split("0::", 1)[1].strip("/")
    cgroup = Path("/sys/fs/cgroup") / relative
    cap = (cgroup / "memory.max").read_text().strip()
    if (
        cap == UNLIMITED
        or int(cap) > CGROUP_LIMIT_GIB * 1024**3
        or (cgroup / "memory.swap.max").read_text().strip() != NO_SWAP
    ):
        raise RuntimeError("run in a MemoryMax=90G MemorySwapMax=0 scope")
    busy = subprocess.check_output(
        ["nvidia-smi", "--query-compute-apps=pid", "--format=csv,noheader"], text=True
    )
    free, pressure = memory()
    if busy.strip() or free < MIN_FREE_GIB or pressure > PSI_LIMIT:
        raise RuntimeError(
            "pilot needs exclusive GPU, at least 80 GiB available and low memory pressure"
        )

    def watchdog():
        while True:
            time.sleep(1)
            free, pressure = memory()
            if free < RESERVE_GIB or pressure > PSI_LIMIT:
                os.kill(os.getpid(), signal.SIGTERM)
                return

    threading.Thread(target=watchdog, daemon=True).start()


def train(args, tokenizer):
    """Check provenance and parity, then atomically publish the local pilot result."""
    import torch
    from transformers import Qwen3_5ForCausalLM

    from dreamference.hardware.adapter_base_digest import AdapterBaseDigest

    if args.steps < 1 or args.output.exists():
        raise ValueError("choose a positive step count and a new output directory")
    source = json.loads((args.base / "source.json").read_text(encoding="utf-8"))
    if source != {"revision": REVISION, "digest": AdapterBaseDigest.compute(args.snapshot)}:
        raise ValueError("reconstructed base does not match the served snapshot")
    reference = json.loads(args.reference.read_text(encoding="utf-8"))
    if reference["revision"] != REVISION or reference["model"] != BASE:
        raise ValueError("reference is for another base")
    guard()
    if not torch.cuda.is_available():
        raise RuntimeError("CUDA is unavailable")
    model, info = Qwen3_5ForCausalLM.from_pretrained(
        args.base,
        local_files_only=True,
        dtype=torch.bfloat16,
        device_map={"": "cuda:0"},
        output_loading_info=True,
    )
    if any(
        info.get(k) for k in ("missing_keys", "unexpected_keys", "mismatched_keys", "error_msgs")
    ):
        raise ValueError("reconstructed text checkpoint differs from model configuration")
    train_file = args.corpus / "train.jsonl"
    error = parity(model, tokenizer, reference["records"], probes(tokenizer, train_file))
    training = [r["messages"] for r in rows(train_file)]
    validation = {}
    for row in rows(args.corpus / "validation.jsonl"):
        validation.setdefault((row["locale"], row["kind"]), row["messages"])
    with TemporaryDirectory(dir=args.output.parent) as temp:
        stage = Path(temp) / "adapter"
        stage.mkdir()
        result = optimize(model, tokenizer, training, list(validation.values()), args.steps, stage)
        result.update(
            source=source,
            max_parity_error=error,
            train_sha256=hashlib.sha256(train_file.read_bytes()).hexdigest(),
        )
        (stage / "pilot.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
        stage.rename(args.output)


def main():
    """Run the requested preparation or training stage."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("corpus", type=Path)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("count")
    capture_args = sub.add_parser("capture")
    capture_args.add_argument("--port", type=int, default=8000)
    capture_args.add_argument("output", type=Path)
    run = sub.add_parser("train")
    run.add_argument("base", type=Path)
    run.add_argument("reference", type=Path)
    run.add_argument("output", type=Path)
    run.add_argument("--steps", type=int, default=16)
    args = parser.parse_args()
    if args.snapshot.name != REVISION:
        parser.error("snapshot revision must match the pinned default")
    tokenizer = AutoTokenizer.from_pretrained(args.snapshot, local_files_only=True)
    if args.command == COUNT:
        for split in ("train", "validation"):
            lengths = [
                tuple(map(len, encode(tokenizer, row["messages"])))
                for row in rows(args.corpus / (split + ".jsonl"))
            ]
            sys.stdout.write(
                json.dumps(
                    {
                        "split": split,
                        "examples": len(lengths),
                        "sequence_tokens": sum(map(sum, lengths)),
                        "assistant_tokens": sum(a for _, a in lengths),
                        "max_length": max(map(sum, lengths)),
                    }
                )
                + "\n"
            )
    elif args.command == CAPTURE:
        capture(tokenizer, args.corpus / "train.jsonl", args.port, args.output)
    else:
        train(args, tokenizer)


if __name__ == "__main__":
    main()
