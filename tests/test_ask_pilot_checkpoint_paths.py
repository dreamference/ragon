"""Error and parsing paths of the Ask pilot helpers (parity check, probes, guard, checkpoint)."""

import json
import subprocess
import sys
from pathlib import Path

import pytest

from scripts.adapters import ask_checkpoint, ask_pilot


def record(chosen="a", top=None):
    return {"chosen": chosen, "top": top or {"a": -0.1, "b": -1.0, "c": -2.0}}


def test_compare_top_returns_worst_error():
    text = ["a", "b", "c"]
    scores = [-0.1, -1.1, -2.0]
    assert ask_pilot._compare_top(0, record(), text, scores) == pytest.approx(0.1)


def test_compare_top_rejects_argmax_disagreement_and_short_reference():
    with pytest.raises(ValueError, match="argmax disagrees"):
        ask_pilot._compare_top(3, record(chosen="b"), ["a", "b", "c"], [0, 0, 0])
    with pytest.raises(ValueError, match="probe 1: argmax"):
        ask_pilot._compare_top(1, record(top={"a": -0.1}), ["a"], [-0.1])


def test_compare_top_rejects_missing_nonfinite_and_drifting_tokens():
    with pytest.raises(ValueError, match="top token missing"):
        ask_pilot._compare_top(0, record(), ["a", "b"], [-0.1, -1.0])
    nan = record(top={"a": float("nan"), "b": -1.0, "c": -2.0})
    with pytest.raises(ValueError, match="top token missing"):
        ask_pilot._compare_top(0, nan, ["a", "b", "c"], [0, 0, 0])
    with pytest.raises(ValueError, match=r"differs by 0\.500"):
        ask_pilot._compare_top(0, record(), ["a", "b", "c"], [-0.6, -1.0, -2.0])


class Tokenizer:
    def apply_chat_template(self, messages, tokenize, add_generation_prompt, enable_thinking):
        assert not tokenize and add_generation_prompt and enable_thinking is False
        return "|".join(m["content"] for m in messages) + "|"

    def encode(self, text, add_special_tokens):
        assert add_special_tokens is False
        return list(text.encode())


def test_encode_splits_prompt_from_supervised_suffix():
    messages = [{"content": "hi"}, {"content": "yo"}]
    prompt, target = ask_pilot.encode(Tokenizer(), messages)
    assert bytes(prompt) == b"hi|"
    assert bytes(target) == b"yo<|im_end|>"


def test_rows_streams_jsonl(tmp_path):
    path = tmp_path / "t.jsonl"
    path.write_text('{"a": 1}\n{"a": 2}\n')
    assert [r["a"] for r in ask_pilot.rows(path)] == [1, 2]


CAPTURE_CHILD = """
import codecs
import io
import json
import locale
import sys
from pathlib import Path
from types import SimpleNamespace

repo, source, output, mode = sys.argv[1:]
assert sys.flags.utf8_mode == int(mode)
assert codecs.lookup(locale.getpreferredencoding(False)).name == (
    "ascii" if mode == "0" else "utf-8"
)
sys.path.insert(0, repo)
sys.modules["transformers"] = SimpleNamespace(AutoTokenizer=None)
sys.modules["scripts.adapters.ask_checkpoint"] = SimpleNamespace(REVISION="synthetic")
from scripts.adapters import ask_pilot

# Echo the corpus text through a synthetic completion without a tokenizer or server.
ask_pilot.probes = lambda tokenizer, path: (
    list(row["text"].encode("utf-8")) for row in ask_pilot.rows(path)
)
def completion(request, timeout):
    ids = json.loads(request.data)["prompt"]
    token = bytes(ids).decode("utf-8")
    logs = {"top_logprobs": [{token: -0.5}], "tokens": [token]}
    response = {"model": ask_pilot.BASE, "choices": [{"logprobs": logs}]}
    return io.BytesIO(json.dumps(response).encode("ascii"))

ask_pilot.urllib.request.urlopen = completion
ask_pilot.capture(None, Path(source), 1, Path(output))
"""


def run_capture(tmp_path, source, mode, output):
    repo = Path(__file__).resolve().parents[1]
    return subprocess.run(
        [
            sys.executable,
            "-BPS",
            "-X",
            f"utf8={mode}",
            "-c",
            CAPTURE_CHILD,
            repo,
            source,
            output,
            mode,
        ],
        cwd=tmp_path,
        env={"HOME": str(tmp_path), "LC_ALL": "C", "PYTHONCOERCECLOCALE": "0"},
        capture_output=True,
        check=False,
        timeout=10,
    )


@pytest.mark.skipif(sys.platform == "win32", reason="The pilot proof uses the POSIX C locale")
def test_capture_rejects_raw_utf8_jsonl_with_utf8_mode_disabled(tmp_path):
    payload = "café 日本語 العربية".encode()
    source = tmp_path / "train.jsonl"
    source.write_bytes(b'{"text": "' + payload + b'"}\n')

    reference = tmp_path / "reference.json"
    working = run_capture(tmp_path, source, "1", reference)
    assert working.returncode == 0, working.stderr
    output_bytes = reference.read_bytes()
    assert output_bytes.isascii()
    assert b"caf\\u00e9" in output_bytes
    (record,) = json.loads(output_bytes)["records"]
    assert bytes(record["ids"]) == payload
    assert record["chosen"].encode("utf-8") == payload

    rejected = tmp_path / "rejected.json"
    failing = run_capture(tmp_path, source, "0", rejected)
    assert failing.returncode == 1, failing.stderr
    assert b"in rows" in failing.stderr
    assert b"UnicodeDecodeError: 'ascii' codec can't decode byte 0xc3" in failing.stderr
    assert not rejected.exists()


@pytest.mark.xfail(
    strict=True,
    reason="bug #65: UnicodeDecodeError: 'ascii' codec can't decode byte 0xc3 in rows() (Path.open without encoding)",
)
@pytest.mark.skipif(sys.platform == "win32", reason="The pilot proof uses the POSIX C locale")
def test_capture_reads_raw_utf8_jsonl_with_utf8_mode_disabled(tmp_path):
    payload = "café 日本語 العربية".encode()
    source = tmp_path / "train.jsonl"
    source.write_bytes(b'{"text": "' + payload + b'"}\n')

    output = tmp_path / "capture.json"
    run = run_capture(tmp_path, source, "0", output)
    assert run.returncode == 0, run.stderr.decode(errors="replace")
    (record,) = json.loads(output.read_bytes())["records"]
    assert bytes(record["ids"]) == payload
    assert record["chosen"].encode("utf-8") == payload


def test_probes_yield_three_prefixes_per_locale_and_kind(tmp_path):
    path = tmp_path / "t.jsonl"
    lines = []
    for locale in ask_pilot.LOCALES:
        for kind in ask_pilot.KINDS:
            messages = [{"content": "q"}, {"content": f"{locale}{kind}"}]
            lines.append(json.dumps({"locale": locale, "kind": kind, "messages": messages}))
            # a later duplicate must not replace the first example
            other = [{"content": "z"}, {"content": "zzzz"}]
            lines.append(json.dumps({"locale": locale, "kind": kind, "messages": other}))
    path.write_text("\n".join(lines))
    out = list(ask_pilot.probes(Tokenizer(), path))
    assert len(out) == 27
    assert all(bytes(o).startswith(b"q|") for o in out)
    assert bytes(out[0]) == b"q|"
    assert bytes(out[1]) == b"q|enans"


def test_probes_missing_pair_raises(tmp_path):
    path = tmp_path / "t.jsonl"
    path.write_text(json.dumps({"locale": "en", "kind": "answer", "messages": []}) + "\n")
    with pytest.raises((KeyError, IndexError)):
        list(ask_pilot.probes(Tokenizer(), path))


def test_guard_refuses_unbounded_cgroup(tmp_path, monkeypatch):
    cgroup = tmp_path / "sys" / "fs" / "cgroup" / "grp"
    cgroup.mkdir(parents=True)
    (cgroup / "memory.swap.max").write_text("0\n")
    real = ask_pilot.Path

    def fake_path(*parts):
        text = "/".join(str(p) for p in parts)
        if text == "/proc/self/cgroup":
            return real(tmp_path / "cg")
        if text == "/sys/fs/cgroup":
            return real(tmp_path / "sys" / "fs" / "cgroup")
        return real(*parts)

    (tmp_path / "cg").write_text("0::/grp\n")
    monkeypatch.setattr(ask_pilot, "Path", fake_path)
    for cap in ("max\n", str(200 * 1024**3) + "\n"):
        (cgroup / "memory.max").write_text(cap)
        with pytest.raises(RuntimeError, match="MemoryMax=90G"):
            ask_pilot.guard()
    (cgroup / "memory.max").write_text(str(90 * 1024**3))
    (cgroup / "memory.swap.max").write_text("max\n")
    with pytest.raises(RuntimeError, match="MemoryMax=90G"):
        ask_pilot.guard()
    # bounded scope but a busy GPU: refused before any watchdog thread starts
    (cgroup / "memory.swap.max").write_text("0\n")
    monkeypatch.setattr(subprocess, "check_output", lambda *a, **k: "1234\n")
    monkeypatch.setattr(ask_pilot, "memory", lambda: (500.0, 0.0))
    with pytest.raises(RuntimeError, match="exclusive GPU"):
        ask_pilot.guard()
    monkeypatch.setattr(subprocess, "check_output", lambda *a, **k: "")
    monkeypatch.setattr(ask_pilot, "memory", lambda: (10.0, 0.0))
    with pytest.raises(RuntimeError, match="exclusive GPU"):
        ask_pilot.guard()
    monkeypatch.setattr(ask_pilot, "memory", lambda: (500.0, 11.0))
    with pytest.raises(RuntimeError, match="exclusive GPU"):
        ask_pilot.guard()


def test_checkpoint_parameters_keep_text_weights_and_drop_scales(tmp_path):
    names = [
        "model.language_model.layers.0.q_proj.weight",
        "model.language_model.layers.0.q_proj.weight_scale",
        "model.language_model.layers.0.q_proj.weight_scale_2",
        "model.language_model.layers.0.q_proj.input_scale",
        "model.language_model.layers.0.k_proj.k_scale",
        "model.language_model.layers.0.v_proj.v_scale",
        "model.visual.blocks.0.weight",
        "lm_head.weight",
    ]
    index = {"weight_map": dict.fromkeys(names, "x.safetensors")}
    (tmp_path / "model.safetensors.index.json").write_text(json.dumps(index))
    assert list(ask_checkpoint.parameters(tmp_path)) == [
        (names[0], "model.layers.0.q_proj.weight"),
        ("lm_head.weight", "lm_head.weight"),
    ]


def test_reconstruct_refuses_unpinned_snapshot_reader_and_existing_output(tmp_path):
    pytest.importorskip("dreamference.hardware.adapter_base_digest")
    reader = tmp_path / "reader.py"
    reader.write_text("# not the pinned reader\n")
    wrong = tmp_path / "other-revision"
    wrong.mkdir()
    with pytest.raises(ValueError, match="pinned default snapshot"):
        ask_checkpoint.reconstruct(wrong, reader, tmp_path / "out")
    pinned = tmp_path / ask_checkpoint.REVISION
    pinned.mkdir()
    with pytest.raises(ValueError, match="pinned default snapshot"):
        ask_checkpoint.reconstruct(pinned, reader, tmp_path / "out")


def test_reconstruct_refuses_existing_destination(tmp_path, monkeypatch):
    pinned = tmp_path / ask_checkpoint.REVISION
    pinned.mkdir()
    reader = tmp_path / "reader.py"
    reader.write_text("x")
    monkeypatch.setattr(
        ask_checkpoint, "READER_SHA256", ask_checkpoint.hashlib.sha256(b"x").hexdigest()
    )
    dest = tmp_path / "out"
    dest.mkdir()
    with pytest.raises(FileExistsError):
        ask_checkpoint.reconstruct(pinned, reader, dest)
