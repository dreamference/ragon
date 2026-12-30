"""Exercise a Metal stream that emits visible text and then fails a model forward."""

import json
from pathlib import Path
import sys
import tempfile


def stream_result(raw):
    if not raw.startswith("HTTP/1.1 200"):
        raise ValueError("stream did not return HTTP 200")
    events = [json.loads(line[6:]) for line in raw.splitlines() if line.startswith("data: {")]
    text = [
        i
        for i, e in enumerate(events)
        if any("first chunk" in c.get("text", "") for c in e.get("choices", []))
    ]
    error = [i for i, e in enumerate(events) if "a failed forward" in str(e.get("error", {}))]
    if len(error) != 1 or not text or max(text) >= error[0]:
        raise ValueError("expected visible model text before exactly one stream error")
    return events


def execute(server, engine, output):
    sys.path.insert(0, str(engine / "tests"))
    import metal_request_span_test as metal

    output.mkdir(mode=0o700, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="s179-", dir="/tmp") as tmp:
        root = Path(tmp)
        model = root / "model"
        model.mkdir()
        metal.write_checkpoint(model, tool_call=True, pieces=["first chunk"])
        tokenizer = model / "tokenizer.json"
        data = json.loads(tokenizer.read_text())
        fail = next(t for t in data["added_tokens"] if t["content"] == metal.FAILS)
        data["added_tokens"].remove(fail)
        data["added_tokens"].append(dict(fail, special=False))
        tokenizer.write_text(json.dumps(data))
        writer = metal.Writer(root / "w.sock")
        original = sys.argv
        try:
            sys.argv = [__file__, str(server)]
            for mode in ("off", "on"):
                flags = ["--telemetry", writer.path] if mode == "on" else []
                with metal.run(root, *flags) as run:
                    raw = run.ask(
                        metal.COMPLETIONS,
                        metal.completion("plain prompt", stream=True, max_tokens=16),
                    )
                    (output / (mode + ".http")).write_text(raw)
                    stream_result(raw)
                    rows = writer.spans(int(mode == "on"))
                    (output / (mode + ".json")).write_text(json.dumps(rows, indent=2))
                    if metal.ends(rows) != (
                        [metal.INTERNAL] if mode == "on" else []
                    ) or writer.connections != int(mode == "on"):
                        raise ValueError(
                            "wrong record count, outcome, error kind or connection count"
                        )
                (output / (mode + ".log")).write_bytes((root / "serve.log").read_bytes())
        finally:
            sys.argv = original
            writer.listener.close()
