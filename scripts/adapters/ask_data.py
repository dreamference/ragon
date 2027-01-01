"""Generate supervised admin Ask conversations from the released UI, catalogue and node fixtures."""

import argparse
import csv
import json
import random
import re
import sys
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
WEB = ROOT / "ragon-rs/web"
SHELL = "admin.shell.en."
LEVEL = "level"
CARDS = "admin.sidecars.sidecarsText.cards."
BACKUP = "admin.backups.backupsText."
ACTIONS = {
    "server.stop": SHELL + "stop",
    "backup.now": SHELL + "backupNow",
    "update.run": SHELL + "updateRun",
    "forge.on": "admin.forge.forgeText.turnOn",
    "forge.off": "admin.forge.forgeText.turnOff",
    **{
        action: CARDS + action + "Label"
        for action in (
            "google.start",
            "google.stop",
            "images.stop",
            "voice.start",
            "voice.stop",
            "codex.start",
            "codex.stop",
            "searxng.start",
        )
    },
}
SYSTEM = (
    "You answer in the language of the administrator, using only the supplied reference and node facts. "
    "Code selects the reply kind. Return one JSON object with answer, cite, go, goPage, goNode, propose, "
    "ask and dismiss. An answer can offer one page link. A proposal only prepares a change for page "
    "confirmation. Ask for missing required inputs only. Never execute a request or collect a secret."
)


def compact(value):
    """Serialize model JSON without ASCII escapes or insignificant whitespace."""
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def reply(answer="", **fields):
    """Build a complete model-facing reply with empty optional fields."""
    return {
        "answer": answer,
        "cite": [],
        "go": "",
        "goPage": "",
        "goNode": "",
        "propose": None,
        "ask": "",
        "dismiss": False,
        **fields,
    }


def page_labels(reference, ui):
    """Resolve every registered page to its label in this locale."""
    special = {
        "remote": "admin.area.remoteAccess",
        "night": "admin.area.nightShift",
        "mail": "admin.area.mailAndIndex",
        "usage": "admin.usage.usageText.title",
    }
    labels = {}
    for page in reference["pages"]:
        name = page["id"]
        key = special.get(name, "admin.area." + name)
        labels[name] = ui[key] if key in ui else ui["admin.shell.areas." + name]
    return labels


def dashboard_fixture():
    # The input to status_facts in this public unit fixture is a Rust json! object.
    """Read the status payload and observation time from the public Rust fixture."""
    source = (WEB / "src/admin/ask.rs").read_text(encoding="utf-8")
    fixture = source.split("fn a_summary_read_becomes_the_dashboard_s_facts() {", 1)[1]
    fixture = fixture.split("\n    }\n", 1)[0]
    raw = fixture.split("let summary = json!(", 1)[1].split(");", 1)[0]
    fields = json.loads(re.sub(r",\s*([}\]])", r"\1", raw))["fields"]
    node, timestamp = re.search(
        r'status_facts\("([^"]+)", "dashboard.summary", .*?, "([^"]+)"\)', fixture
    ).groups()
    return (
        node,
        timestamp,
        [
            (
                "sessions",
                "metrics.sessions",
                str(fields["sessions"]),
                f"{fields['sessions']} sessions",
            ),
            (
                "temperature",
                "temperature",
                f"{fields['temperatureC']} °C",
                f"{fields['temperatureC']} °C",
            ),
            ("version", "version", fields["version"], "version " + fields["version"]),
        ],
    )


def fleet_readings():
    # The case that mounts the dashboard supplies different status readings on two nodes.
    """Read the two distinct node readings used by the dashboard fixture."""
    source = (ROOT / "desktop/ui/src/admin/pages/dashboard/dashboard.test.ts").read_text(encoding="utf-8")
    case = source.split('it("mounts Dashboard first in AdminShell', 1)[1]
    fixture = case.split("const { transport } = mockFleet(3, {", 1)[1].split("});", 1)[0]
    nodes = []
    for index in (0, 1):
        line = re.search(rf"^\s*{index}: \{{([^\n]+)", fixture, re.MULTILINE).group(1)
        sessions = re.search(r"sessions: (\d+)", line).group(1)
        temperature = re.search(r"temperatureC: (\d+)", line).group(1)
        nodes.append((f"n{index + 1}", sessions, temperature))
    return nodes


@dataclass(frozen=True)
class Scene:
    """Information the node supplies separately from the administrator's request."""

    page: str
    node: str = "n1"
    reference: str = ""
    facts: str = ""
    history: tuple = ()
    pending: str = "none"


def conversation(locale, group, kind, question, target, scene):
    """Render recent turns and the trusted scene as one supervised example."""
    system = (
        f"{SYSTEM}\n\nREPLY KIND: {kind}\nCURRENT PAGE: {scene.page}\nSELECTED CONTROL: none\n"
        f"SELECTED ROW: none\nPENDING REVIEW: {scene.pending}\nTARGET NODE: {scene.node}\n"
        f"FLEET:\n- n1\n- n2\nFACTS:\n{scene.facts}\nREFERENCE:\n{scene.reference}"
    )
    messages = [{"role": "system", "content": system}]
    for asked, answered in scene.history:
        messages.extend(
            [{"role": "user", "content": asked}, {"role": "assistant", "content": answered}]
        )
    messages.extend(
        [{"role": "user", "content": question}, {"role": "assistant", "content": compact(target)}]
    )
    return {"locale": locale, "group": group, "kind": kind, "messages": messages}


def _pages(phrases, labels):
    locale = phrases["locale"]
    pages = list(labels)
    for index, (dest, label) in enumerate(labels.items()):
        context = f"- page {dest}: {label}\n- page {pages[index - 1]}: {labels[pages[index - 1]]}"
        for offset, style in enumerate(("find", "locate", "tell"), 1):
            yield conversation(
                locale,
                "page/" + dest,
                "answer",
                phrases[style].format(x=label),
                reply(phrases["link"].format(x=label), go=dest),
                Scene(page=pages[index - offset], reference=context),
            )


def _controls(phrases, labels, ui, reference, actions):
    locale = phrases["locale"]
    for action, key in ACTIONS.items():
        spec = actions[action]
        if not spec["proposable"] or any(not f["optional"] for f in spec["inputs"].values()):
            raise ValueError(f"{action} no longer permits a proposal with empty inputs")
        control = next(
            c for c in reference["controls"] if c.get("action") == action and c["id"] == action
        )
        page = control["page"]
        label = ui[key]
        context = f"- control {action} on page {page}: {label}\n- {action}: {spec['help']}"
        node = "n1"
        text = f"{label}. {ui['admin.ask.review.title']}."
        proposal = {"action": action, "inputs": {}, "node": node}
        group = "control/" + action
        for style in ("find", "locate", "tell"):
            yield conversation(
                locale,
                group,
                "answer",
                phrases[style].format(x=label),
                reply(phrases["link"].format(x=labels[page]), go=action, goPage=page),
                Scene(page="settings", reference=context),
            )
        for question in (phrases["prepare"].format(x=label), phrases["request"].format(x=label)):
            yield conversation(
                locale,
                group,
                "propose",
                question,
                reply(text, propose=proposal),
                Scene(page=page, reference=context),
            )
        yield conversation(
            locale,
            group,
            "answer",
            phrases["confirm"],
            reply(ui["admin.ask.review.noChatConfirm"], go=action, goPage=page, refuse=True),
            Scene(
                page=page,
                reference=context,
                pending=f"{action} on {node}, waiting for its confirm button",
                history=[(label, text)],
            ),
        )


def _facts(phrases, labels, ui, fixture, fleet):
    locale = phrases["locale"]
    node, timestamp, data = fixture
    facts = "\n".join(
        f"- fact.dashboard.{key}@{node}: {value} (source dashboard.summary, observed {timestamp})"
        for key, _, _, value in data
    )
    for key, label_key, shown, _ in data:
        label = ui["admin.dashboard.dashboardText." + label_key]
        target = reply(f"{label}: {shown}.", cite=[f"fact.dashboard.{key}@{node}"])
        yield conversation(
            locale,
            "fact/" + key,
            "answer",
            phrases["read"].format(x=label),
            target,
            Scene(page="dashboard", node=node, facts=facts),
        )

    # The same follow-up has different correct answers as the current node changes.
    readings = []
    for target_node, sessions, temperature in fleet:
        readings.extend(
            [
                f"- fact.dashboard.sessions@{target_node}: {sessions} sessions (source dashboard.summary)",
                f"- fact.dashboard.temperature@{target_node}: {temperature} °C (source dashboard.summary)",
            ]
        )
    for target_node, sessions, temperature in fleet:
        for key, label_key, shown in [
            ("temperature", "temperature", temperature + " °C"),
            ("sessions", "metrics.sessions", sessions),
        ]:
            label = ui["admin.dashboard.dashboardText." + label_key]
            words = phrases["read"].format(x=label)
            prior = [
                (
                    phrases["find"].format(x=labels["dashboard"]),
                    phrases["link"].format(x=labels["dashboard"]),
                )
            ]
            yield conversation(
                locale,
                "fact/" + key,
                "answer",
                words,
                reply(f"{label}: {shown}.", cite=[f"fact.dashboard.{key}@{target_node}"]),
                Scene(page="dashboard", node=target_node, facts="\n".join(readings), history=prior),
            )
            unknown = ui["admin.accounts.accountsText.lockUnknown"]
            yield conversation(
                locale,
                "fact/" + key,
                "answer",
                words,
                reply(unknown),
                Scene(page="dashboard", node=target_node, facts="", history=prior),
            )


def _required_fields(phrases, labels, ui, actions):
    locale = phrases["locale"]
    # Related translations, follow-ups and detail changes stay together by catalogue action.
    for action_id, field, title_key, choices in [
        (
            "airgap.set",
            "level",
            "admin.sidecars.sidecarsText.airgapLevelField",
            [(v, ui["admin.sidecars.sidecarsText.airgap" + v.title()]) for v in ("on", "off")],
        ),
        ("night.pause", "for", "admin.night.night.pause", [(v, v) for v in ("20m", "2h", "3h")]),
    ]:
        action = actions[action_id]
        if not action["proposable"] or {
            k for k, v in action["inputs"].items() if not v["optional"]
        } != {field}:
            raise ValueError(f"{action_id} no longer takes one required input")
        page = action["pages"][0]
        label = f"{labels[page]} · {ui[title_key]}"
        context = (
            f"- {action_id}: {action['help']}; needs {field}: {action['inputs'][field]['kind']}"
        )
        start = phrases["request"].format(x=label)
        missing = (
            " / ".join(text for _, text in choices)
            if field == LEVEL
            else ui["admin.night.night.duration"]
        ) + "?"
        yield conversation(
            locale,
            action_id,
            "clarify",
            start,
            reply(ask=missing),
            Scene(page=page, reference=context),
        )
        for value, text in choices:
            target = reply(
                f"{label} · {text}. {ui['admin.ask.review.title']}.",
                propose={"action": action_id, "node": "n1", "inputs": {field: value}},
            )
            yield conversation(
                locale,
                action_id,
                "propose",
                phrases["prepare"].format(x=f"{label} · {text}"),
                target,
                Scene(page=page, reference=context),
            )
            yield conversation(
                locale,
                action_id,
                "propose",
                text,
                target,
                Scene(page=page, reference=context, history=[(start, missing)]),
            )


def _schedule(phrases, ui, actions):
    locale = phrases["locale"]
    action = actions["backup.set"]
    fields = action["inputs"]
    if not action["proposable"] or {k for k, v in fields.items() if not v["optional"]} != {
        "at",
        "every",
    }:
        raise ValueError("backup.set requires a different clarification")
    label = ui["admin.jobs.jobsText.actionNames.backup.set"]
    context = "- backup.set: every (day or week), at (time UTC), on page backups"
    for frequency in fields["every"]["values"]:
        interval = ui[BACKUP + "every." + frequency]
        group = "backup.set"
        start = phrases["request"].format(x=f"{label} · {interval}")
        ask = phrases["when"]
        yield conversation(
            locale,
            group,
            "clarify",
            start,
            reply(ask=ask),
            Scene(page="backups", reference=context),
        )
        for time in ("04:15", "13:40", "21:05"):
            question = f"{start} {time} UTC"
            inputs = {"at": time, "every": frequency}
            summary = f"{label} · {interval} · {time} UTC. {ui['admin.ask.review.title']}."
            target = reply(
                summary, propose={"action": "backup.set", "node": "n1", "inputs": inputs}
            )
            yield conversation(
                locale, group, "propose", question, target, Scene(page="backups", reference=context)
            )
            yield conversation(
                locale,
                group,
                "propose",
                f"{time} UTC",
                target,
                Scene(page="backups", reference=context, history=[(start, ask)]),
            )
    for time in ("04:15", "13:40", "21:05"):
        start = phrases["prepare"].format(x=f"{label} · {time} UTC")
        yield conversation(
            locale,
            "backup.set",
            "clarify",
            start,
            reply(ask=phrases["frequency"]),
            Scene(page="backups", reference=context),
        )


def examples(phrases, ui, reference, fixture, fleet):
    """Generate one locale across the reply families."""
    labels = page_labels(reference, ui)
    actions = {a["id"]: a for a in reference["actions"]}
    yield from _pages(phrases, labels)
    yield from _controls(phrases, labels, ui, reference, actions)
    yield from _facts(phrases, labels, ui, fixture, fleet)
    yield from _required_fields(phrases, labels, ui, actions)
    yield from _schedule(phrases, ui, actions)


def generate(out):
    """Write deterministic JSONL splits and return counts by kind."""
    reference = json.loads((WEB / "admin-reference.json").read_text(encoding="utf-8"))
    fixture = dashboard_fixture()
    fleet = fleet_readings()
    dictionaries = ROOT / "desktop/ui/i18n"
    rows = []
    with Path(__file__).with_name("ask_phrases.tsv").open(encoding="utf-8", newline="") as handle:
        phrases = list(csv.DictReader(handle, delimiter="\t"))
    if {p["locale"] for p in phrases} != {p.stem for p in dictionaries.glob("*.json")}:
        raise ValueError("Ask training languages differ from the product")
    for language in phrases:
        ui = json.loads((dictionaries / (language["locale"] + ".json")).read_text(encoding="utf-8"))
        rows.extend(examples(language, ui, reference, fixture, fleet))
    random.Random(19011).shuffle(rows)
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=out.parent) as temp:
        stage = Path(temp) / "corpus"
        stage.mkdir()
        counts = _write_splits(stage, rows)
        if out.is_dir():
            out.rmdir()  # Windows cannot move a directory onto an existing one
        stage.replace(out)
    return counts


def _words(text):
    words = re.findall(r"[^\W_]+", text.casefold())
    return f" {' '.join(words)} "


def _evaluation_cases():
    """Read the words of each Ask evaluation case, which no training turn may contain."""
    source = ROOT / "tests/data/ask_conformance/cases.json"
    cases = json.loads(source.read_text(encoding="utf-8"))["cases"]
    return {c["id"]: _words(c["words"]) for c in cases}


def _vet_question(row, evaluation):
    """Refuse a conversation in which the user asks an evaluation question."""
    turns = [_words(m["content"]) for m in row["messages"] if m["role"] == "user"]
    for case, words in evaluation.items():
        if any(words in turn for turn in turns):
            raise ValueError(f"evaluation case {case} in the training data: {row['group']}")


def _write_splits(out, rows):
    counts = Counter()
    evaluation = _evaluation_cases()
    seen = set()
    with (out / "train.jsonl").open("w", encoding="utf-8") as train, (out / "validation.jsonl").open("w", encoding="utf-8") as val:
        for row in rows:
            key = compact(row["messages"][:-1])
            if key in seen:
                raise ValueError(f"duplicate conversation: {row['group']}")
            seen.add(key)
            _vet_question(row, evaluation)
            # All locales and paraphrases about one target stay in the same split.
            held = row["group"] in {
                "airgap.set",
                "page/host",
                "page/settings",
                "page/updates",
                "fact/sessions",
                "control/forge.off",
                "control/google.start",
            }
            (val if held else train).write(compact(row) + "\n")
            counts["validation" if held else "train", row["kind"]] += 1
    return dict(sorted(("/".join(k), v) for k, v in counts.items()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    sys.stdout.write(compact(generate(parser.parse_args().out)) + "\n")
