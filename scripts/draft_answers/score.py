"""Score recorded draft answers and prepare or consume blinded judge questions."""

import argparse
from hashlib import sha256
import json
import re
from collections import defaultdict
from pathlib import Path
from typing import Final

from checks import DIFFERENT, SAME, check

DATA: Final = Path(__file__).parent
SETUPS: Final = "DPB"
LIMIT: Final = 6
FAMILIES: Final = {"claude", "gpt", "gemini"}
BAD_INPUT: Final = (OSError, ValueError, KeyError, TypeError, AttributeError)

def visible(text):
    return re.sub(r"<\|(?:user|observation)\|>$", "", text.partition("</think>")[2])

def decoder(path):
    data = json.loads(path.read_text())
    direct = [*range(33, 127), *range(161, 173), *range(174, 256)]
    other = [b for b in range(256) if b not in direct]
    table = {chr(b): b for b in direct}
    table.update((chr(i), b) for i, b in enumerate(other, 256))
    vocab = {i: piece for piece, i in data["model"]["vocab"].items()}
    special = {t["id"]: t["content"].encode() for t in data["added_tokens"]}
    def decode(ids):
        pieces = (special[i] if i in special else bytes(table[c] for c in vocab[i]) for i in ids)
        return b"".join(pieces).decode("utf-8", "replace")
    return decode

def read_rows(args, reference, prompts, reasons):
    decode = decoder(args.tokenizer)
    seen, changes, retokenized = set(), defaultdict(dict), set()
    rehearsal = False
    paths = sorted(args.rows.glob("[DPB].[0-9]*.jsonl"))
    for path, line in ((p, l) for p in paths for l in p.read_text().splitlines()):
        try:
            row = json.loads(line)
            rehearsal |= row["run"]["build"] == "standin"
            name = row["prompt_id"], row["effort"]
            old = reference[name]
            expected = prompts[name[0]]["render"][name[1]]["ids_sha256"]
            if not row["prompt_sha256"] == expected == old["prompt_sha256"]:
                raise ValueError(f"wrong prompt hash for {name}")
            cut, ids = row["end"] != old["end"], row["ids"]
            text = old["text"] if ids == old["ids"] else decode(ids)
        except (KeyError, TypeError, ValueError) as error:
            reasons.append(f"{path.name}: {error}")
            continue
        unit = path.name[0], name
        seen.add(unit)
        if text != old["text"] or cut:
            changes[unit][text] = changes[unit].get(text, False) or cut
        elif ids != old["ids"]:
            retokenized.add(unit)
    reasons.extend(f"missing {s} {' '.join(n)}" for s in SETUPS for n in reference if (s, n) not in seen)
    return rehearsal, changes, retokenized

def question(template, judge, request, a, b):
    a, b = (a, b) if judge == 1 else (b, a)
    text = template.format(request=request, a=a, b=b)
    return sha256(text.encode()).hexdigest(), text

def replies(folder, asked, controls):
    valid, first, seen = {}, {}, set()
    for path in sorted(folder.glob("*.json")):
        try:
            file = json.loads(path.read_text())
            judge, family, model = file["judge"], file["family"], file["model"]
            if judge not in asked or family not in FAMILIES or not model.strip():
                continue
            identity = judge, model
            if identity in seen or judge in valid or first.setdefault(judge, family) != family:
                continue
            seen.add(identity)
            answers = defaultdict(list)
            for entry in file["replies"]:
                answers[entry["sha256"]].append(entry["reply"])
            bad = any(len(r) > 2 or (len(r) == 2 and word(r[0])) or any(not isinstance(t, str) for t in r)
                      for r in answers.values())
            if bad or answers.keys() != asked[judge].keys():
                continue
            if any(word(answers[h][-1]) != w for h, w in controls[judge].items()):
                continue
            valid[judge] = family, " ".join(model.split()), answers
        except BAD_INPUT:
            continue
    return valid if len({v[0] for v in valid.values()}) == len(valid) else {}

def word(reply):
    first, *_ = reply.splitlines() or [""]
    return first if first in (SAME, DIFFERENT) else None

def decision(a, b, cut, spec):
    if cut or not b.strip():
        return "rule", DIFFERENT, "cut" if cut else "empty visible answer"
    if a == b:
        return "rule", SAME, "visible text unchanged"
    if meaning := check(a, b, spec):
        return "program", meaning, spec["kind"] + " check"
    return "judges", "OPEN", "needs valid replies"

def collect(changes, ref, prompts, kinds, asked, template):
    for (setup, name), texts in changes.items():
        spec, old = kinds[name[0]], ref[name]["text"]
        request = prompts[name[0]]["messages"][-1]["content"]
        for new, cut in texts.items():
            a, b = visible(old), visible(new)
            by, meaning, why = decision(a, b, cut, spec)
            hashes = {}
            for judge in asked if meaning == "OPEN" else ():
                h, text = question(template, judge, request, a, b)
                asked[judge][h], hashes[judge] = text, h
            yield setup, name, spec["kind"], old, new, by, meaning, why, hashes

def controls_for(asked, pairs, template):
    controls = {}
    for judge, qs in asked.items():
        items, controls[judge] = list(qs.items()), {}
        for i, p in enumerate(pairs if items else ()):
            h, text = question(template, judge, p["request"], p["a"], p["b"])
            items.insert(i * 2, (h, text))
            controls[judge][h] = SAME if p["same"] else DIFFERENT
        asked[judge] = dict(items)
    return controls

def headline(title, result, kit, counts):
    (n, m), (p, pm), (b, bm) = counts
    print(f"{title} {result} | D {n} of 120 differ (limit {LIMIT}), {m} changed meaning"
          f" | P {p}, {pm} | B {b}, {bm} | kit {kit}")

def score(args):
    ref = map(json.loads, (DATA / "reference.jsonl").read_text().splitlines())
    reference = {(r["prompt_id"], r["effort"]): r for r in ref}
    prompts = {p["id"]: p for p in map(json.loads, args.prompts.read_text().splitlines())}
    kinds, reasons = json.loads((DATA / "kinds.json").read_text()), []
    rehearsal, changes, retokenized = read_rows(args, reference, prompts, reasons)
    asked, template = {1: {}, 2: {}}, (DATA / "question.txt").read_text()
    blocks = list(collect(changes, reference, prompts, kinds["questions"], asked, template))
    controls = controls_for(asked, kinds["known_pairs"], template)
    if args.command == "questions":
        for judge, items in asked.items():
            if items:
                args.output.mkdir(exist_ok=True, parents=True)
                qs = [{"sha256": h, "question": t} for h, t in items.items()]
                (args.output / f"judge-{judge}.json").write_text(json.dumps(dict(judge=judge, questions=qs)))
        return 0
    decided, rendered, changed = replies(args.output, asked, controls), [], set()
    for setup, name, kind, old, new, by, meaning, why, hashes in blocks:
        evidence, votes = [], []
        for judge in sorted(hashes.keys() & decided.keys()):
            family, model, answers = decided[judge]
            tries = answers[hashes[judge]]
            votes.append(word(tries[-1]))
            evidence.extend(f"REPLY {family} {model}: {' '.join(r.splitlines())}" for r in tries)
        if DIFFERENT in votes or votes == [SAME, SAME]:
            meaning, why = (DIFFERENT if DIFFERENT in votes else SAME), "judge replies"
        if meaning == DIFFERENT:
            changed.add((setup, name))
        elif meaning == "OPEN":
            reasons.append(f"{setup} {' '.join(name)} {why}")
        block = f"DIFFERS {setup} {' '.join(name)} | kind {kind} | {by}: {meaning}, {why}"
        rendered.extend((block, *evidence, "REFERENCE", old, "NEW", new, "END"))
    counts = [(sum(s == x for s, _ in changes), sum(s == x for s, _ in changed)) for x in SETUPS]
    d, p, b = (n > LIMIT or m for n, m in counts)
    if b or d or p:
        reasons.insert(0, "B control breaks the rule" if b else "D or P breaks the rule")
    result = "FAIL" if (d or p) and not b else "OPEN" if reasons else "PASS"
    headline("REHEARSAL" if rehearsal else "ANSWERS", result, args.kit, counts)
    for why in reasons:
        print("WHY", " ".join(why.splitlines()))
    print("SAME TEXT FROM OTHER TOKENS", " | ".join(f"{x} {sum(s == x for s, _ in retokenized)}" for x in SETUPS))
    print("\n".join(rendered))
    return ("PASS", "FAIL", "OPEN").index(result)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("command", choices=("questions", "verdict"))
    for name in ("rows", "output", "--prompts", "--tokenizer"):
        parser.add_argument(name, type=Path, **({"required": True} if name.startswith("-") else {}))
    parser.add_argument("--kit", default="")
    args = parser.parse_args()
    try:
        return score(args)
    except BAD_INPUT as error:
        if args.command == "questions":
            parser.exit(2, f"{error}\n")
        headline("ANSWERS", "OPEN", args.kit, [(0, 0)] * 3)
        print("WHY", " ".join(str(error).splitlines()))
        print("SAME TEXT FROM OTHER TOKENS D 0 | P 0 | B 0")
        return 2
if __name__ == "__main__":
    raise SystemExit(main())
