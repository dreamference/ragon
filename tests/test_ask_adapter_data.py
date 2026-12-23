"""Ask adapter training data observes the admin reply, catalogue and evidence contracts."""

import json
from collections import defaultdict

from dreamference.admin.catalogue import load_catalogue, vet_action_inputs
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
