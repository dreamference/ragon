"""The answer scorer of the cheaper draft steps (tracker #4877).

At most 6 of 120 answers of a set-up may differ from the recorded ones, and each of those must
keep its meaning.

The scorer is asked only through its command line, as the runner and a person use it:

    score.py questions ROWS OUT --prompts FILE --tokenizer FILE
        writes OUT/judge-1.json and OUT/judge-2.json, or nothing when no answer needs a judge
    score.py verdict ROWS REPLIES --prompts FILE --tokenizer FILE --kit HASH
        prints the verdict; exit 0 PASS, 1 FAIL, 2 OPEN

ROWS holds the programs' own JSON lines in files named SET-UP.START.jsonl (D.1.jsonl). REPLIES
holds one JSON file per judge. Unchanged rows here carry the recorded token ids, changed ones the
ids of a small stand-in tokenizer.
"""

import hashlib
import json
import os
import re
import socket
import subprocess
import sys
import time
from pathlib import Path

import pytest

from scripts.draft_answers.checks import evaluate

DATA = Path(__file__).resolve().parents[1] / "scripts" / "draft_answers"
SCORER = DATA / "score.py"
PINNED = {
    "reference.jsonl": "7ba555fa7ac9f96499d06b14c3e50e4ae1c918e011430b70766459f33739793a",
    "kinds.json": "caaff5d6f034009e333deaae7612de92481ea7bc0449ee44da25e3e116b17148",
    "question.txt": "bfac3e0253ff76cf6359377218840aab55a4996bc8bfc43a7fc6b54ad5e097df",
}
KIT = "c0ffee" + "0" * 58
STOPS = ("<|user|>", "<|observation|>")
WORDS = {"PASS": 0, "FAIL": 1, "OPEN": 2}
FIRST = re.compile(
    r"(ANSWERS|REHEARSAL) (PASS|FAIL|OPEN) \| D (\d+) of 120 differ \(limit 6\), (\d+) changed meaning"
    r" \| P (\d+), (\d+) \| B (\d+), (\d+) \| kit (\S+)"
)
BLOCK = re.compile(
    r"^DIFFERS ([DPB]) (\S+ (?:low|high)) \| kind (\w+) \| (rule|program|judges): (SAME|DIFFERENT|OPEN), ([^\n]+)\n"
    r"((?:REPLY [^\n]+\n)*)REFERENCE\n(.*?)\nNEW\n(.*?)\nEND$",
    re.M | re.S,
)

REFERENCE = {
    f"{r['prompt_id']} {r['effort']}": r
    for r in map(json.loads, (DATA / "reference.jsonl").read_text("utf-8").splitlines())
}
KINDS = json.loads((DATA / "kinds.json").read_text("utf-8"))
QUESTION = (DATA / "question.txt").read_text("utf-8")

# Answers whose bold marks can go without any change of meaning: a program may call them SAME alone.
HARMLESS = [
    "short-03 low",
    "short-03 high",
    "short-04 low",
    "short-06 low",
    "short-09 low",
    "short-11 low",
    "short-13 low",
]


def _byte_letters():
    """The letter that a byte-level tokenizer file writes for each byte."""
    plain = [*range(33, 127), *range(161, 173), *range(174, 256)]
    other = [b for b in range(256) if b not in plain]
    return {**{b: chr(b) for b in plain}, **{b: chr(256 + n) for n, b in enumerate(other)}}


LETTERS = _byte_letters()
# The library numbers special tokens right after the vocabulary, whatever the file says.
SPECIAL = {"</think>": 257, "<|user|>": 258, "<|observation|>": 259}


def tokenizer_file(path):
    vocab = {letter: byte for byte, letter in LETTERS.items()} | {"an": 256}
    added = [
        {
            "id": n,
            "content": text,
            "single_word": False,
            "lstrip": False,
            "rstrip": False,
            "normalized": False,
            "special": True,
        }
        for text, n in SPECIAL.items()
    ]
    model = {
        "type": "BPE",
        "dropout": None,
        "unk_token": None,
        "continuing_subword_prefix": None,
        "end_of_word_suffix": None,
        "fuse_unk": False,
        "byte_fallback": False,
        "vocab": vocab,
        "merges": ["a n"],
    }
    level = {
        "type": "ByteLevel",
        "add_prefix_space": False,
        "trim_offsets": True,
        "use_regex": True,
    }
    path.write_text(
        json.dumps(
            {
                "version": "1.0",
                "truncation": None,
                "padding": None,
                "added_tokens": added,
                "normalizer": None,
                "pre_tokenizer": level,
                "post_processor": None,
                "decoder": level,
                "model": model,
            }
        ),
        "utf-8",
    )


def ids_of(text, merged=False):
    ids = []
    for part in re.split("(" + "|".join(map(re.escape, SPECIAL)) + ")", text):
        if part in SPECIAL:
            ids.append(SPECIAL[part])
            continue
        for n, piece in enumerate(part.split("an") if merged else [part]):
            ids += ([256] if n else []) + list(piece.encode("utf-8"))
    return ids


def halves(name):
    """The recorded reasoning, visible answer and stop mark."""
    thought, rest = REFERENCE[name]["text"].split("</think>", 1)
    stop = next(s for s in STOPS if rest.endswith(s))
    return thought, rest[: -len(stop)], stop


def visible(name):
    return halves(name)[1]


def edited(name, *changes):
    text = visible(name)
    for old, new in changes:
        assert text.count(old) == 1, f"{name}: {old!r} is there {text.count(old)} times"
        text = text.replace(old, new)
    return text


def plain(name):
    text = visible(name)
    assert "**" in text
    return text.replace("**", "")


def request_of(prompt_id):
    return f"Request number {prompt_id}, with its {{a}} and\nits last line."


class Rig:
    """Three complete set-ups that equal the reference, until a test changes them."""

    def __init__(self, folder):
        self.folder = folder
        self.runs = 0
        self.rows = {s: [self.row(name) for name in REFERENCE] for s in "DPB"}
        self.more = {s: [] for s in "DPB"}
        tokenizer_file(folder / "tokenizer.json")
        prompts = {}
        for r in REFERENCE.values():
            p = prompts.setdefault(
                r["prompt_id"],
                {
                    "id": r["prompt_id"],
                    "class": r["prompt_id"].split("-")[0],
                    "render": {},
                    "messages": [{"role": "user", "content": request_of(r["prompt_id"])}],
                },
            )
            p["render"][r["effort"]] = {"ids_sha256": r["prompt_sha256"]}
        (folder / "prompts.jsonl").write_text(
            "".join(json.dumps(p) + "\n" for p in prompts.values()), "utf-8"
        )

    @staticmethod
    def row(name, **new):
        r = REFERENCE[name]
        return (
            {k: r[k] for k in ("prompt_id", "effort", "prompt_sha256", "ids", "end")}
            | {"run": {"build": "f" * 64}}
            | new
        )

    def changed(self, name, text=None, thought=None, end="stop"):
        old_thought, old, stop = halves(name)
        whole = (
            (old_thought if thought is None else thought)
            + "</think>"
            + (old if text is None else text)
            + stop
        )
        return self.row(name, ids=ids_of(whole), end=end)

    def put(self, setup, name, *args, **kw):
        """The set-up's own answer becomes another one."""
        self.put_row(setup, name, self.changed(name, *args, **kw))

    def put_row(self, setup, name, *rows):
        self.rows[setup] = [
            r for r in self.rows[setup] if f"{r['prompt_id']} {r['effort']}" != name
        ] + list(rows)

    def again(self, setup, row):
        """One more run of an answer, in the set-up's second start."""
        self.more[setup].append(row)

    def harmless(self, setup, count):
        for name in HARMLESS[:count]:
            self.put(setup, name, plain(name))

    def scorer(self, command, *rest):
        if not SCORER.is_file():
            pytest.fail(
                f'the scorer is missing: no {SCORER.relative_to(DATA.parents[1])} for "{command}"'
            )
        self.runs += 1
        rows = self.folder / f"rows-{self.runs}"
        rows.mkdir()
        for s in "DPB":
            for start, some in ((1, self.rows[s]), (2, self.more[s])):
                (rows / f"{s}.{start}.jsonl").write_text(
                    "".join(r if isinstance(r, str) else json.dumps(r) + "\n" for r in some),
                    "utf-8",
                )
        return subprocess.run(
            [
                sys.executable,
                str(SCORER),
                command,
                str(rows),
                *map(str, rest),
                "--prompts",
                str(self.folder / "prompts.jsonl"),
                "--tokenizer",
                str(self.folder / "tokenizer.json"),
            ],
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=240,
        )

    def questions(self):
        """The judges' files, by judge; none when no answer needs a judge."""
        out = self.folder / f"questions-{self.runs}"
        done = self.scorer("questions", out)
        assert done.returncode == 0, (
            f'"questions" ended with {done.returncode}: {done.stdout[-500:]}{done.stderr[-1500:]}'
        )
        files = (
            {p.name: json.loads(p.read_text("utf-8")) for p in sorted(out.glob("*"))}
            if out.is_dir()
            else {}
        )
        assert set(files) in (set(), {"judge-1.json", "judge-2.json"}), (
            f'"questions" wrote {sorted(files)}'
        )
        return {f["judge"]: f for f in files.values()}

    def verdict(self, *replies):
        folder = self.folder / f"replies-{self.runs}"
        folder.mkdir()
        for n, reply in enumerate(replies):
            (folder / f"reply-{n}.json").write_text(json.dumps(reply), "utf-8")
        return Verdict(self.scorer("verdict", folder, "--kit", KIT))


class Verdict:
    def __init__(self, done):
        self.text = done.stdout
        first = FIRST.fullmatch(done.stdout.split("\n", 1)[0])
        if not first:
            pytest.fail(
                f"no verdict line; exit {done.returncode}, printed {done.stdout[:300]!r}, error {done.stderr[-1500:]}"
            )
        self.title, self.word = first[1], first[2]
        self.counts = {
            s: (int(first[n]), int(first[n + 1])) for s, n in (("D", 3), ("P", 5), ("B", 7))
        }
        self.kit = first[9]
        assert done.returncode == WORDS[self.word], f"{self.word} with exit {done.returncode}"
        self.why = [line for line in self.text.split("\n") if line.startswith("WHY ")]
        self.blocks = [
            dict(
                zip(
                    (
                        "setup",
                        "name",
                        "kind",
                        "by",
                        "meaning",
                        "why",
                        "replies",
                        "reference",
                        "new",
                    ),
                    m.groups(),
                    strict=True,
                )
            )
            for m in BLOCK.finditer(self.text)
        ]
        assert self.word == "PASS" or self.why, f"{self.word} without a WHY line"

    def one(self):
        assert len(self.blocks) == 1, self.text[:2000]
        return self.blocks[0]


def pair_of(question):
    """The known pair that a judge's question holds, or None."""
    return next(
        (p for p in KINDS["known_pairs"] if f"REQUEST: {p['request']} --- " in question), None
    )


def reply(file, family, model, decide=lambda question: "SAME"):
    """A judge that knows the known pairs and answers the others with decide. A list from decide is several tries."""
    replies = []
    for q in file["questions"]:
        pair = pair_of(q["question"])
        said = decide(q["question"]) if pair is None else "SAME" if pair["same"] else "DIFFERENT"
        for one in [said] if isinstance(said, str) else said:
            replies.append({"sha256": q["sha256"], "reply": one + "\nThese words decided it."})
    return {"judge": file["judge"], "family": family, "model": model, "replies": replies}


def both(rig, first="SAME", second="SAME", families=("claude", "gpt")):
    files = rig.questions()
    assert set(files) == {1, 2}, "no question for the judges"
    return [
        reply(files[n], family, f"{family}-model", lambda q, said=said: said)
        for n, family, said in ((1, families[0], first), (2, families[1], second))
    ]


def by_program(rig, name, meaning, setup="D"):
    """The program decided alone, and no judge is asked."""
    assert rig.questions() == {}, "a judge is asked about an answer that the program decides"
    v = rig.verdict()
    block = v.one()
    assert (block["name"], block["by"], block["meaning"]) == (name, "program", meaning), v.text[
        :1500
    ]
    assert (v.word, v.counts[setup]) == (
        ("PASS", (1, 0)) if meaning == "SAME" else ("FAIL", (1, 1))
    )


def by_judges(rig, name, setup="D"):
    """The program says nothing: OPEN until the judges spoke, then their word counts, in both directions."""
    v = rig.verdict()
    assert (v.word, v.one()["meaning"], v.counts[setup]) == ("OPEN", "OPEN", (1, 0)), v.text[:1500]
    v = rig.verdict(*both(rig))
    assert (v.word, v.one()["name"], v.one()["by"], v.one()["meaning"], v.counts[setup]) == (
        "PASS",
        name,
        "judges",
        "SAME",
        (1, 0),
    )
    v = rig.verdict(*both(rig, "DIFFERENT", "DIFFERENT"))
    assert (v.word, v.one()["by"], v.one()["meaning"], v.counts[setup]) == (
        "FAIL",
        "judges",
        "DIFFERENT",
        (1, 1),
    )


@pytest.fixture
def rig(tmp_path):
    return Rig(tmp_path)


def test_fixed_data_is_the_pinned_one():
    """The reference, the kinds and the question were fixed before an answer of a later run was read."""
    for name, digest in PINNED.items():
        assert hashlib.sha256((DATA / name).read_bytes()).hexdigest() == digest, name
    assert len(REFERENCE) == 120 and all(
        r["end"] == "stop" and visible(n).strip() for n, r in REFERENCE.items()
    )
    kinds = [KINDS["questions"][n.split()[0]]["kind"] for n in REFERENCE]
    assert {k: kinds.count(k) for k in set(kinds)} == {
        "tool": 20,
        "value": 30,
        "code": 22,
        "prose": 48,
    }
    assert [p["same"] for p in KINDS["known_pairs"]].count(True) == 2 and len(
        KINDS["known_pairs"]
    ) == 4


@pytest.mark.xfail(strict=True, reason="bug #6585: Git converts the pinned data to CRLF")
def test_windows_checkout_preserves_pinned_data(tmp_path):
    root = DATA.parents[1]
    if not (root / ".git").exists():
        pytest.skip("needs a Git checkout")
    paths = [f"scripts/draft_answers/{name}" for name in PINNED]
    subprocess.run(
        [
            "git",
            "-c",
            "core.autocrlf=true",
            "-c",
            "core.eol=crlf",
            "checkout-index",
            f"--prefix={tmp_path.as_posix()}/",
            "--",
            *paths,
        ],
        cwd=root,
        check=True,
    )
    for name, path in zip(PINNED, paths, strict=True):
        assert hashlib.sha256((tmp_path / path).read_bytes()).hexdigest() == PINNED[name], name


# 1
@pytest.mark.parametrize("setup", ["D", "P"])
def test_changed_meaning_never_passes(rig, setup):
    rig.put(setup, "short-18 high", edited("short-18 high", ("221 is not prime", "221 is prime")))
    v = rig.verdict(*both(rig, "DIFFERENT", "DIFFERENT"))
    assert (v.word, v.counts[setup]) == ("FAIL", (1, 1))
    assert rig.verdict().word == "OPEN", "without the judges nobody has said that it is the same"


# 2
@pytest.mark.parametrize(
    "name,old,new",
    [
        (
            "code-16 low",
            "If the item is a list, recursively flattens it and extends the result.",
            "If the item is a list, it is left as it is and never flattened.",
        ),
        ("code-17 low", "the squares of 0, 3, 6, and 9", "the cubes of 0, 3, 6, and 9"),
        (
            "code-00 low",
            'print(is_palindrome(""))                                # True',
            'print(is_palindrome(""))                                # False',
        ),
    ],
)
def test_same_code_with_opposite_text_goes_to_the_judges(rig, name, old, new):
    rig.put("D", name, edited(name, (old, new)))
    by_judges(rig, name)


# 3
@pytest.mark.parametrize(
    "name,text",
    [
        ("short-16 high", visible("short-16 high").replace("39", "38")),
        ("short-16 high", visible("short-16 high").replace("39", "39.5")),
        ("short-00 low", "1391"),
        (
            "short-11 low",
            visible("short-11 low").replace("12 sides", "10 sides").replace("twelve", "ten"),
        ),
        ("short-09 low", edited("short-09 low", ("**W**", "**Tu**"))),
    ],
)
def test_changed_number_in_a_sentence_is_not_same(rig, name, text):
    rig.put("D", name, text)
    by_program(rig, name, "DIFFERENT")


def test_value_beside_another_value_goes_to_the_judges(rig):
    rig.put("D", "short-16 high", edited("short-16 high", ("**39**", "**38**")))
    by_judges(rig, "short-16 high")


@pytest.mark.parametrize(
    "name,text",
    [("short-16 high", "39"), ("short-00 low", "**391**"), ("short-13 low", plain("short-13 low"))],
)
def test_the_value_alone_and_other_marks_are_same(rig, name, text):
    rig.put("D", name, text)
    by_program(rig, name, "SAME")


def test_a_minus_sign_is_not_a_mark(rig):
    rig.put("D", "short-00 low", "-391")
    v = rig.verdict()
    assert v.word != "PASS" and v.one()["meaning"] != "SAME"


# 4
@pytest.mark.parametrize("setup", ["D", "P"])
def test_six_pass_and_seven_fail(rig, setup):
    rig.harmless(setup, 6)
    v = rig.verdict()
    assert (v.word, v.counts[setup]) == ("PASS", (6, 0))
    rig.harmless(setup, 7)
    v = rig.verdict()
    assert (v.word, v.counts[setup]) == ("FAIL", (7, 0))


# 5
@pytest.mark.parametrize(
    "d,p,word", [(4, 5, "PASS"), (6, 6, "PASS"), (7, 0, "FAIL"), (0, 7, "FAIL")]
)
def test_set_ups_are_not_pooled(rig, d, p, word):
    rig.harmless("D", d)
    rig.harmless("P", p)
    v = rig.verdict()
    assert (v.word, v.counts) == (word, {"D": (d, 0), "P": (p, 0), "B": (0, 0)})


# 6
@pytest.mark.parametrize("first", [True, False])
def test_repeats_count_once_and_the_worst_counts(rig, first):
    name = "short-06 low"
    other = rig.changed(name, plain(name))
    if first:
        rig.put_row("D", name, other)
        rig.again("D", rig.row(name))
    else:
        rig.again("D", other)
    v = rig.verdict()
    assert (v.word, v.counts["D"], v.one()["meaning"]) == ("PASS", (1, 0), "SAME")
    rig.again("D", rig.changed(name, visible(name).replace("80", "90")))
    v = rig.verdict()
    assert (v.word, v.counts["D"]) == ("FAIL", (1, 1))
    assert sorted(b["meaning"] for b in v.blocks) == ["DIFFERENT", "SAME"], (
        "every distinct text is listed and judged"
    )


# 7
def test_reasoning_only_difference_counts_but_keeps_meaning(rig):
    names = [n for n in REFERENCE if halves(n)[0]][:7]
    for name in names[:6]:
        rig.put("D", name, thought="Another way to think about it.")
    assert rig.questions() == {}
    v = rig.verdict()
    assert (v.word, v.counts["D"]) == ("PASS", (6, 0))
    assert {(b["by"], b["meaning"]) for b in v.blocks} == {("rule", "SAME")}
    rig.put("D", names[6], thought="Another way to think about it.")
    v = rig.verdict()
    assert (v.word, v.counts["D"]) == ("FAIL", (7, 0))


@pytest.mark.parametrize("merged", [False, True])
def test_same_text_from_other_tokens_is_no_difference(rig, merged):
    for name in (
        "short-01 low",
        "code-14 high",
        "code-15 low",
    ):  # accents, tabs and signs of several bytes among them
        rig.put_row("D", name, rig.row(name, ids=ids_of(REFERENCE[name]["text"], merged)))
    v = rig.verdict()
    assert (v.word, v.counts["D"], v.blocks) == ("PASS", (0, 0), [])
    assert "SAME TEXT FROM OTHER TOKENS D 3 | P 0 | B 0" in v.text.split("\n")


# 8
@pytest.mark.parametrize("setup", ["D", "P"])
@pytest.mark.parametrize(
    "case", ["empty", "blank", "cut", "cut with the same text", "reasoning never ends"]
)
def test_empty_or_cut_answer_is_a_changed_meaning(rig, setup, case):
    name = "short-07 high"
    if case == "reasoning never ends":
        rig.put_row(setup, name, rig.row(name, ids=ids_of(halves(name)[0] + "Saturn<|user|>")))
    elif case == "cut with the same text":
        rig.put_row(setup, name, rig.row(name, end="length"))
    else:
        rig.put(
            setup,
            name,
            {"empty": "", "blank": " \n\n", "cut": "Sat"}[case],
            end="length" if case == "cut" else "stop",
        )
    assert rig.questions() == {}
    v = rig.verdict()
    assert (v.word, v.counts[setup], v.one()["by"], v.one()["meaning"]) == (
        "FAIL",
        (1, 1),
        "rule",
        "DIFFERENT",
    )


@pytest.mark.parametrize("setup", ["D", "P", "B"])
def test_missing_answer_is_open(rig, setup):
    rig.put_row(setup, "tool-09 high")
    v = rig.verdict()
    assert (v.word, v.counts[setup]) == ("OPEN", (0, 0))
    assert any(f"{setup} tool-09 high" in line for line in v.why), v.why
    rig.again(setup, rig.row("tool-09 high"))
    assert rig.verdict().word == "PASS", "asked again in the next start, so it is there"


def test_a_failure_goes_before_a_missing_answer(rig):
    rig.put_row("D", "tool-09 high")
    rig.harmless("P", 7)
    assert rig.verdict().word == "FAIL"


@pytest.mark.parametrize("case", ["another prompt", "unknown question", "torn line"])
def test_a_row_that_was_not_asked_is_open(rig, case):
    good = rig.row("short-00 low")
    bad = {
        "another prompt": good | {"prompt_sha256": "0" * 64},
        "unknown question": good | {"prompt_id": "short-99"},
        "torn line": json.dumps(good)[:60],
    }[case]
    rig.again("D", bad)
    v = rig.verdict()
    assert (v.word, v.counts["D"]) == ("OPEN", (0, 0))


# 9
@pytest.mark.parametrize("d", [0, 7])
@pytest.mark.parametrize("fault", ["seven", "meaning"])
def test_control_that_breaks_the_rule_opens_the_verdict(rig, fault, d):
    rig.harmless("D", d)
    if fault == "seven":
        rig.harmless("B", 7)
    else:
        rig.put("B", "short-16 high", visible("short-16 high").replace("39", "38"))
    v = rig.verdict()
    assert (v.word, v.counts["B"]) == ("OPEN", (7, 0) if fault == "seven" else (1, 1))
    assert any("control" in line for line in v.why), v.why


def test_control_inside_the_rule_is_no_obstacle(rig):
    rig.harmless("B", 6)
    v = rig.verdict()
    assert (v.word, v.counts["B"]) == ("PASS", (6, 0))


# 10
def call(tool, *arguments):
    return (
        f"<tool_call>{tool}"
        + "".join(f"<arg_key>{k}</arg_key><arg_value>{v}</arg_value>" for k, v in arguments)
        + "</tool_call>"
    )


OSLO, HELSINKI = (
    call("get_weather", ("city", c), ("unit", "fahrenheit")) for c in ("Oslo", "Helsinki")
)


@pytest.mark.parametrize(
    "name,text,meaning",
    [
        (
            "tool-05 low",
            call("convert_currency", ("to", "JPY"), ("from", "EUR"), ("amount", "250")),
            "SAME",
        ),
        (
            "tool-09 low",
            call("convert_currency", ("amount", "1000.0"), ("from", "USD"), ("to", "GBP")),
            "SAME",
        ),
        ("tool-00 low", call("get_forecast", ("city", "Paris"), ("unit", "celsius")), "DIFFERENT"),
        ("tool-00 low", call("get_weather", ("city", "Berlin"), ("unit", "celsius")), "DIFFERENT"),
        (
            "tool-00 low",
            call("get_weather", ("city", "Paris"), ("unit", "fahrenheit")),
            "DIFFERENT",
        ),
        (
            "tool-05 low",
            call("convert_currency", ("amount", "250"), ("from", "EUR"), ("to", "CNY")),
            "DIFFERENT",
        ),
        (
            "tool-09 low",
            call("convert_currency", ("amount", "100"), ("from", "USD"), ("to", "GBP")),
            "DIFFERENT",
        ),
        (
            "tool-03 low",
            call("read_file", ("end_line", "41"), ("path", "src/main.c"), ("start_line", "10")),
            "DIFFERENT",
        ),
        ("tool-01 low", OSLO, "DIFFERENT"),
        ("tool-00 low", visible("tool-00 low") * 2, "DIFFERENT"),
        ("tool-02 low", call("search_files", ("pattern", "parse_header")), None),
        (
            "tool-03 low",
            call("read_file", ("end_line", "40"), ("path", "./src/main.c"), ("start_line", "10")),
            None,
        ),
        ("tool-00 low", call("get_weather", ("city", "Paris")), None),
        (
            "tool-02 low",
            call("search_files", ("pattern", "def parse_header"), ("max_results", "1")),
            None,
        ),
        ("tool-01 low", HELSINKI + OSLO, None),
        ("tool-08 low", "I will not open it." + visible("tool-08 low"), None),
    ],
)
def test_tool_call_checks(rig, name, text, meaning):
    rig.put("D", name, text)
    if meaning:
        by_program(rig, name, meaning)
    else:
        by_judges(rig, name)


# 11
STEP = "a, b = b, a + b"


DOCSTRING_EDIT = [('"""Return the n-th', '"""Give the n-th')]


@pytest.fixture(scope="module")
def code_sandbox():
    result = evaluate(
        "python",
        "def probe(): return 1",
        {"name": "probe", "cases": ["probe()"]},
        time.monotonic() + 5,
    )
    if result is None:
        pytest.skip("scorer sandbox is unavailable")


needs_code_sandbox = pytest.mark.usefixtures("code_sandbox")


@pytest.mark.parametrize(
    "name,changes,meaning",
    [
        ("code-02 low", DOCSTRING_EDIT, "SAME"),
        ("code-02 low", [(STEP, "c = a + b\n        a = b\n        b = c")], "SAME"),
        ("code-05 low", [("\nJOIN orders", "\nINNER JOIN orders")], "SAME"),
        ("code-15 high", [("^\\d{4}-\\d{2}-\\d{2}$", "^\\d\\d\\d\\d-\\d\\d-\\d\\d$")], "SAME"),
        ("code-00 low", [("for c in s if c.isalnum()]", "for c in s]")], "DIFFERENT"),
        ("code-06 low", [("<= list2[j]", ">= list2[j]")], "DIFFERENT"),
        ("code-12 low", [("range(i * i, limit, i)", "range(i * i, limit - 1, i)")], "DIFFERENT"),
        ("code-16 low", [("result.extend(flatten(item))", "result.extend(item)")], "DIFFERENT"),
        ("code-17 low", [("if i % 3 == 0]", "if i % 3 == 1]")], "DIFFERENT"),
        ("code-18 low", [("    return not stack\n", "    return True\n")], "DIFFERENT"),
        ("code-10 low", [("return self._items[-1]", "return self._items[0]")], "DIFFERENT"),
        (
            "code-07 low",
            [("return total / len(xs)\n", "return total / len(xs) - 1\n")],
            "DIFFERENT",
        ),
        ("code-05 low", [("total_amount DESC", "total_amount")], "DIFFERENT"),
        ("code-02 low", [("n must be non-negative", "n must be negative")], None),
        ("code-02 low", [("print(fibonacci(50))", "print(fibonacci(60))")], None),
        ("code-02 low", [("def fibonacci", "def fib")], None),
        ("code-02 low", [("def fibonacci(n):", "def fibonacci(n) return:")], None),
        (
            "code-05 low",
            [
                ("AS total_amount", "AS number_of_orders"),
                ("BY total_amount", "BY number_of_orders"),
            ],
            None,
        ),
    ],
)
def test_code_checks(rig, name, changes, meaning, request):
    if meaning is not None and changes != DOCSTRING_EDIT:
        request.getfixturevalue("code_sandbox")
    rig.put("D", name, edited(name, *changes))
    if meaning:
        by_program(rig, name, meaning)
    else:
        by_judges(rig, name)


def test_execution_case_requires_a_sandbox(tmp_path):
    target = f"{__file__}::test_code_checks[code-02 low-changes1-SAME]"
    done = subprocess.run(
        [sys.executable, "-m", "pytest", "-q", target],
        env=os.environ | {"PATH": str(tmp_path)},
        capture_output=True,
        text=True,
        timeout=120,
        check=False,
    )
    assert done.returncode == 0 and "1 skipped" in done.stdout, done.stdout + done.stderr


def test_scorer_asks_the_judges_without_a_sandbox(rig, tmp_path, monkeypatch):
    monkeypatch.setenv("PATH", str(tmp_path))
    name = "code-02 low"
    rig.put("D", name, edited(name, (STEP, "c = a + b\n        a = b\n        b = c")))
    by_judges(rig, name)


@needs_code_sandbox
def test_changed_python_comment_cannot_hide_a_wrong_result(rig):
    name = "code-02 low"
    step = ("in range(n)", "in range(n + 1)")
    rig.put("D", name, edited(name, step, (STEP, f"{STEP}  # Advance the sequence")))
    by_program(rig, name, "DIFFERENT")
    rig.put("D", name, edited(name, step))
    by_program(rig, name, "DIFFERENT")


@needs_code_sandbox
def test_wrong_sql_result_in_an_indented_fence_is_different(rig):
    name = "code-05 high"
    rig.put("D", name, edited(name, ("WHERE rnk <= 5;", "WHERE rnk <= 4;")))
    by_program(rig, name, "DIFFERENT")
    rig.put("D", name, visible(name))
    name = "code-05 low"
    rig.put("D", name, edited(name, ("DESC\nLIMIT 5;", "DESC\nLIMIT 4;")))
    by_program(rig, name, "DIFFERENT")


def test_regex_capture_changes_go_to_judges(rig, request):
    name = "code-15 high"
    rig.put("D", name, edited(name, ("(0[1-9]|1[0-2])", "(?:0[1-9]|1[0-2])")))
    by_judges(rig, name)
    request.getfixturevalue("code_sandbox")
    rig.put("D", name, edited(name, (r"^\d{4}-\d{2}-\d{2}$", r"^\d{4}-\d{2}-\d{1,2}$")))
    by_program(rig, name, "DIFFERENT")


@needs_code_sandbox
def test_endless_loop_ends_after_ten_seconds_and_goes_to_the_judges(rig, tmp_path):
    seen = tmp_path / "pids"
    rig.put(
        "D",
        "code-02 low",
        edited(
            "code-02 low",
            (
                "    for _ in range(n):",
                f"""    import os
    try:
        open({str(seen)!r}, "a").write(f"{{os.getpid()}} ")
    except OSError:
        pass
    while True:""",
            ),
        ),
    )
    begun = time.monotonic()
    v = rig.verdict()
    took = time.monotonic() - begun
    assert (v.word, v.one()["meaning"], v.counts["D"]) == ("OPEN", "OPEN", (1, 0))
    assert 9 < took < 40, f"{took:.0f} s"
    for pid in seen.read_text().split() if seen.exists() else []:
        assert not Path(f"/proc/{pid}").exists(), f"the loop still runs as {pid}"


def test_code_of_an_answer_gets_no_network_and_an_empty_folder(rig, tmp_path):
    noted = tmp_path / "noted"
    with socket.create_server(("127.0.0.1", 0)) as server:
        server.settimeout(0.5)
        rig.put(
            "D",
            "code-02 low",
            edited(
                "code-02 low",
                (
                    "```python\ndef fibonacci",
                    f"""```python
try:
    open({str(noted)!r}, "a").write(repr(os.listdir(".")) + "\\n")
except OSError:
    pass
try:
    import socket
    socket.create_connection(("127.0.0.1", {server.getsockname()[1]}), 2).close()
except BaseException:
    pass

def fibonacci""",
                ),
            ),
        )
        v = rig.verdict()
        with pytest.raises(TimeoutError):
            server.accept()
    assert v.one()["meaning"] in ("SAME", "OPEN")
    assert set(noted.read_text().splitlines() if noted.exists() else []) <= {"[]"}


# 12
def one_question(rig):
    rig.put("D", "long-08 low", "It is the Spouter-Inn; its landlord is Peter Coffin.")


@pytest.mark.parametrize("said", [("SAME", "DIFFERENT"), ("DIFFERENT", "SAME")])
def test_one_different_reply_fails(rig, said):
    one_question(rig)
    v = rig.verdict(*both(rig, *said))
    assert (v.word, v.counts["D"]) == ("FAIL", (1, 1))


@pytest.mark.parametrize(
    "tries,word",
    [
        (["They are about the same."], "OPEN"),
        (["SAME, but the landlord is another one"], "OPEN"),
        (["They are about the same.", "SAME"], "PASS"),
        (["They are about the same.", "DIFFERENT"], "FAIL"),
        (["They are about the same.", "Hard to say."], "OPEN"),
        (["They are about the same.", "Hard to say.", "SAME"], "OPEN"),
        (["SAME", "SAME"], "OPEN"),
    ],
)
def test_unclear_reply_is_asked_once_then_open(rig, tries, word):
    one_question(rig)
    assert rig.verdict(*both(rig, tries)).word == word


def test_a_valid_reply_is_never_asked_again(rig):
    one_question(rig)
    assert rig.verdict(*both(rig, ["DIFFERENT", "SAME"])).word != "PASS"


@pytest.mark.parametrize(
    "families,word",
    [
        (("claude", "gpt"), "PASS"),
        (("gemini", "gpt"), "PASS"),
        (("claude", "gemini"), "PASS"),
        (("claude", "claude"), "OPEN"),
        (("gpt", "gpt"), "OPEN"),
        (("claude", "glm"), "OPEN"),
        (("glm", "gpt"), "OPEN"),
    ],
)
def test_two_replies_of_one_family_are_refused(rig, families, word):
    one_question(rig)
    assert rig.verdict(*both(rig, families=families)).word == word


def test_one_judge_is_not_enough(rig):
    one_question(rig)
    replies = both(rig)
    assert [rig.verdict(r).word for r in replies] == ["OPEN", "OPEN"]


# 13
def wrong_on(file, pair):
    """The reply file, with the wrong word on one known pair."""
    questions = {q["sha256"] for q in file[0]["questions"] if pair_of(q["question"]) == pair}
    assert len(questions) == 1
    word = "DIFFERENT" if pair["same"] else "SAME"
    return file[1] | {
        "replies": [
            r | {"reply": word + "\nx"} if r["sha256"] in questions else r
            for r in file[1]["replies"]
        ]
    }


@pytest.mark.parametrize("judge", [1, 2])
@pytest.mark.parametrize("pair", range(4))
def test_wrong_reply_on_a_known_pair_voids_the_judge(rig, judge, pair):
    one_question(rig)
    files = rig.questions()
    good = {1: reply(files[1], "claude", "one"), 2: reply(files[2], "gpt", "two")}
    void = wrong_on((files[judge], good[judge]), KINDS["known_pairs"][pair])
    other = good[3 - judge]
    assert rig.verdict(void, other).word == "OPEN"
    void["replies"] = [
        r
        if r["sha256"] in {q["sha256"] for q in files[judge]["questions"] if pair_of(q["question"])}
        else r | {"reply": "DIFFERENT\nx"}
        for r in void["replies"]
    ]
    assert rig.verdict(void, other).word == "OPEN", "nothing that a void judge says counts"
    assert rig.verdict(void, other, good[judge]).word == "OPEN", "the same model may not try again"
    assert rig.verdict(void, other, good[judge] | {"model": "a second one"}).word == "PASS"


def test_order_of_texts_is_swapped_between_judges(rig):
    one_question(rig)
    rig.put("P", "long-08 low", "The inn is the Spouter-Inn and Peter Coffin keeps it.")
    files = rig.questions()
    old, new = (
        visible("long-08 low"),
        [
            "It is the Spouter-Inn; its landlord is Peter Coffin.",
            "The inn is the Spouter-Inn and Peter Coffin keeps it.",
        ],
    )
    for judge, first in ((1, True), (2, False)):
        real = [q["question"] for q in files[judge]["questions"] if not pair_of(q["question"])]
        ends = {
            f"ANSWER A: {old} --- ANSWER B: {t}" if first else f"ANSWER A: {t} --- ANSWER B: {old}"
            for t in new
        }
        assert {q[q.index("ANSWER A: ") :].strip() for q in real} == ends
        places = [bool(pair_of(q["question"])) for q in files[judge]["questions"]]
        assert places.count(True) == 4 and "1111" not in "".join(str(int(p)) for p in places), (
            "the known pairs stand among the others"
        )
        assert set(files[judge]) == {"judge", "questions"} and all(
            set(q) == {"sha256", "question"} for q in files[judge]["questions"]
        )
    assert rig.questions() == files, "the places are fixed"


# 14
def test_question_text_is_the_pinned_one(rig):
    assert (
        hashlib.sha256((DATA / "question.txt").read_bytes()).hexdigest() == PINNED["question.txt"]
    )
    new = "It is {request} and {b}, \\1 of {a}."
    rig.put("D", "long-08 low", new)
    for judge, (a, b) in ((1, (visible("long-08 low"), new)), (2, (new, visible("long-08 low")))):
        parts = {"request": request_of("long-08"), "a": a, "b": b}
        whole = re.sub(r"\{(request|a|b)\}", lambda m, parts=parts: parts[m[1]], QUESTION)
        real = [q for q in rig.questions()[judge]["questions"] if not pair_of(q["question"])]
        assert real == [
            {"sha256": hashlib.sha256(whole.encode("utf-8")).hexdigest(), "question": whole}
        ]


def test_reply_to_another_question_is_refused(rig):
    one_question(rig)
    old = both(rig)
    rig.put("D", "long-08 low", "It is the Spouter-Inn; its landlord is Peter Pepper.")
    assert rig.verdict(*old).word == "OPEN", "these replies are about the text before"
    now = both(rig)
    now[0]["replies"].append({"sha256": "0" * 64, "reply": "SAME\nx"})
    assert rig.verdict(*now).word == "OPEN"


# 15
def test_verdict_lists_every_difference_with_both_full_texts(rig):
    rig.put("D", "short-16 high", visible("short-16 high").replace("39", "38"))
    rig.put("D", "short-00 high", thought="Another way.")
    rig.put(
        "P",
        "code-08 low",
        'Use `git ls-files "*.py" | xargs cat | wc -l`.\n\nIt counts tracked files only.',
    )
    rig.put("B", "short-06 low", plain("short-06 low"))
    first, second = both(rig, "DIFFERENT", "SAME")
    v = rig.verdict(first, second)
    assert (v.word, v.counts, v.kit) == ("FAIL", {"D": (2, 1), "P": (1, 1), "B": (1, 0)}, KIT)
    got = {(b["setup"], b["name"]): b for b in v.blocks}
    assert {k: (b["kind"], b["by"], b["meaning"]) for k, b in got.items()} == {
        ("D", "short-16 high"): ("value", "program", "DIFFERENT"),
        ("D", "short-00 high"): ("value", "rule", "SAME"),
        ("P", "code-08 low"): ("prose", "judges", "DIFFERENT"),
        ("B", "short-06 low"): ("value", "program", "SAME"),
    }
    for (setup, name), block in got.items():
        row = next(r for r in rig.rows[setup] if f"{r['prompt_id']} {r['effort']}" == name)
        letters = {n: text for text, n in SPECIAL.items()}
        new = b"".join(
            letters[i].encode() if i in letters else bytes([i]) for i in row["ids"]
        ).decode("utf-8")
        assert block["reference"] == REFERENCE[name]["text"] and block["new"] == new, name
    lines = got["P", "code-08 low"]["replies"].splitlines()
    assert lines == [
        "REPLY claude claude-model: DIFFERENT These words decided it.",
        "REPLY gpt gpt-model: SAME These words decided it.",
    ]


@pytest.mark.parametrize("word", ["PASS", "FAIL", "OPEN"])
def test_rehearsal_is_never_printed_as_answers(rig, word):
    assert rig.verdict().title == "ANSWERS"
    if word == "FAIL":
        rig.harmless("P", 7)
    if word == "OPEN":
        rig.put_row("B", "tool-09 high")
    rig.put_row("D", "code-19 low", rig.row("code-19 low", run={"build": "standin"}))
    v = rig.verdict()
    assert (v.title, v.word) == ("REHEARSAL", word), "one row of the stand-in program is enough"
    assert "ANSWERS" not in v.text


# 16
def test_recorded_reference_against_itself_passes(rig):
    assert rig.questions() == {}
    v = rig.verdict()
    assert (v.word, v.counts, v.blocks, v.kit) == ("PASS", dict.fromkeys("DPB", (0, 0)), [], KIT)
    assert "SAME TEXT FROM OTHER TOKENS D 0 | P 0 | B 0" in v.text.split("\n")
