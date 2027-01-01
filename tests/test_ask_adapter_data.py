"""Ask adapter training data observes the admin reply, catalogue and evidence contracts."""

import json
import os
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

import pytest

from dreamference.admin.catalogue import load_catalogue, vet_action_inputs
from scripts.adapters import ask_data
from scripts.adapters.ask_data import ROOT, WEB, generate


def test_generated_conversations_match_the_product(tmp_path):
    generate(tmp_path)
    registry = json.loads((WEB / "admin-reference.json").read_text(encoding="utf-8"))
    actions = {a["id"]: a for a in registry["actions"]}
    pages = {p["id"] for p in registry["pages"]}
    controls = {(c["page"], c["id"]) for c in registry["controls"]}
    catalogue = load_catalogue()
    groups = defaultdict(set)
    kinds = defaultdict(set)
    locales = {p.stem for p in (ROOT / "desktop/ui/i18n").glob("*.json")}
    unique_prompts = set()
    for split in ("train", "validation"):
        rows = (tmp_path / (split + ".jsonl")).read_text(encoding="utf-8").splitlines()
        for line in rows:
            row = json.loads(line)
            messages = row["messages"]
            assert [m["role"] for m in messages] == ["system"] + ["user", "assistant"] * (
                len(messages) // 2
            )
            assert len(messages) <= 11
            key = json.dumps(messages[:-1], sort_keys=True)
            assert key not in unique_prompts
            unique_prompts.add(key)
            groups[split].add(row["group"])
            kinds[split, row["locale"]].add(row["kind"])
            result = json.loads(messages[-1]["content"])
            context = messages[0]["content"]
            assert f"REPLY KIND: {row['kind']}\n" in context
            assert not ({"destination", "review", "execute"} & result.keys())
            if row["kind"] == "propose":
                proposal = result["propose"]
                action = actions[proposal["action"]]
                assert action["proposable"] and proposal["node"] in {"n1", "n2"}
                assert not any(action["inputs"][f]["pageOnly"] for f in proposal["inputs"])
                vet_action_inputs(action["id"], proposal["inputs"], section=catalogue)
                assert not result["ask"] and not result["go"]
            else:
                assert result["propose"] is None
            if row["kind"] == "clarify":
                assert result["ask"] and not (result["go"] or result["answer"])
            if row["kind"] == "answer":
                assert result["answer"].strip() and not result["ask"]
            if result["go"]:
                assert (result["goPage"], result["go"]) in controls or (
                    result["go"] in pages and not result["goPage"]
                )
            for citation in result["cite"]:
                assert f"- {citation}:" in context
                node = citation.split("@")[1]
                assert f"TARGET NODE: {node}\n" in context
        for locale in locales:
            assert kinds[split, locale] == {"answer", "propose", "clarify"}
    assert groups["train"].isdisjoint(groups["validation"])
    assert len(unique_prompts) >= 3000


@pytest.mark.parametrize("turn", ["question", "history"])
@pytest.mark.parametrize("variant", ["{}", "  {}!!", "Please help: {} Thanks."])
def test_an_evaluation_question_blocks_the_corpus(tmp_path, monkeypatch, turn, variant):
    case = json.loads((ROOT / "tests/data/ask_conformance/cases.json").read_text(encoding="utf-8"))[
        "cases"
    ][0]
    leaked = variant.format(case["words"].upper())
    product = ask_data.examples

    def with_a_leak(phrases, *rest):
        yield from product(phrases, *rest)
        if phrases["locale"] == "en":
            history = [(leaked, "An answer.")] if turn == "history" else []
            scene = ask_data.Scene(page="dashboard", history=history)
            question = leaked if turn == "question" else "And now?"
            yield ask_data.conversation(
                "en", "leak", "answer", question, ask_data.reply("An answer."), scene
            )

    monkeypatch.setattr(ask_data, "examples", with_a_leak)
    with pytest.raises(ValueError, match=f"evaluation case {case['id']}"):
        generate(tmp_path / "corpus")
    assert not (tmp_path / "corpus").exists()


def test_the_corpus_reads_only_files_of_the_repository(tmp_path):
    """No conversation, log or node state of a user: whatever the generator opens is a tracked file of this checkout."""
    program = """
import json, os, sys
opened = []
stage_dirs = set()
output_parent = os.path.dirname(os.path.abspath(sys.argv[1]))

def audit(event, args):
    if event == "tempfile.mkdtemp" and os.path.dirname(args[0]) == output_parent:
        stage_dirs.add(args[0])
    elif event == "open":
        path, _, flags = args
        # rmtree opens the empty staging directory itself during cleanup.
        if path in stage_dirs and os.path.isdir(path):
            return
        opened.append((path, flags))

sys.addaudithook(audit)
from pathlib import Path
from scripts.adapters import ask_data
opened.clear()
ask_data.generate(Path(sys.argv[1]))
reads = {
    os.path.realpath(os.fsdecode(path))
    for path, flags in opened
    if isinstance(path, (str, bytes)) and flags & (os.O_WRONLY | os.O_RDWR) != os.O_WRONLY
}
print(json.dumps(sorted(reads)))
"""
    result = subprocess.run(
        [sys.executable, "-c", program, str(tmp_path / "corpus")],
        cwd=ROOT,
        env={**os.environ, "PYTHONPATH": str(ROOT)},
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    assert result.returncode == 0, result.stderr[-2000:]
    library = (Path(sys.prefix).resolve(), Path(sys.base_prefix).resolve())
    read = {
        path
        for path in json.loads(result.stdout)
        if not any(Path(path).is_relative_to(prefix) for prefix in library)
    }
    root = os.path.realpath(ROOT)
    names = subprocess.run(
        ["git", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True
    ).stdout
    tracked = {str(Path(root, name)) for name in names.decode().split("\0") if name}
    assert str(Path(root, "scripts/adapters/ask_phrases.tsv")) in read
    assert read - tracked == set()
