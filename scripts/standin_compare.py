#!/usr/bin/env python3
"""Ask each recorded question of the real service and of its stand-in, and compare the forms.

Status, field names and types are compared, never values. Asking, waiting, limits and kinds of
failure are those of the nightly questions in real_services.py. The receipt is green only when
every selected question was compared and agreed.
"""

import argparse
import fcntl
import http.client
import json
import random
import re
import sys
import time
from collections.abc import Callable
from functools import partial
from pathlib import Path
from typing import Any
from urllib.parse import parse_qsl, urlsplit

import real_services as night

DIFFERS = "stand-in differs"
# A key of an answer may be data. Only what looks like a field name is ever named.
FIELD = re.compile(r"[A-Za-z_][A-Za-z0-9_-]{0,31}")
HIDDEN = "?"
PORTS = {"http": 80, "https": 443}
# What one request hands to night.ask: no expected fields, values or sum, only how to ask.
ASKED = ("service", "question", "url", "method", "body", "repeat", "plain_url")


def worst(kinds: set[str]) -> str:
    """Name the kind that decides a set of results. No result at all is unknown."""
    for kind in (night.WRONG, night.UNKNOWN, night.OUTAGE):
        if kind in kinds:
            return kind
    return night.RIGHT if kinds == {night.RIGHT} else night.UNKNOWN


def unique(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    """Refuse an object that sends one field twice."""
    values = dict(pairs)
    if len(values) != len(pairs):
        raise ValueError("duplicate key")
    return values


def constant(_: str) -> None:
    """Refuse NaN and the infinities, which JSON does not have."""
    raise ValueError("not JSON")


def parse(raw: bytes) -> tuple[bool, Any]:
    """Read one complete JSON document, or say that there is none."""
    try:
        return True, json.loads(raw, object_pairs_hook=unique, parse_constant=constant)
    except (ValueError, RecursionError):
        return False, None


def strings(value: object) -> set[str]:
    """Every string that a request body carries as a value."""
    if isinstance(value, str):
        return {value}
    children = value.values() if isinstance(value, dict) else value
    if not isinstance(value, (dict, list)):
        return set()
    return set().union(*(strings(child) for child in children))


def differences(real: object, mirror: object, sent: set[str], path: str = "") -> set[str]:
    """Paths at which two answers have another field or type. Scalar values are not looked at."""
    if type(real) is not type(mirror):
        return {path or "$"}
    found: set[str] = set()
    if isinstance(real, dict):
        for key in real.keys() | mirror.keys():
            name = key if FIELD.fullmatch(key) and key not in sent else HIDDEN
            child = f"{path}.{name}" if path else name
            if key in real and key in mirror:
                found |= differences(real[key], mirror[key], sent, child)
            else:
                found.add(child)
    elif isinstance(real, list):
        # By position: an entry that only one side sends was never seen on the other.
        for index in range(max(len(real), len(mirror))):
            child = f"{path or '$'}[{index}]"
            if index < len(real) and index < len(mirror):
                found |= differences(real[index], mirror[index], sent, child)
            else:
                found.add(child)
    return found


def origin(url: str) -> tuple[str, str | None, int]:
    """Scheme, host and port of an address."""
    parsed = urlsplit(url)
    port = parsed.port
    return parsed.scheme, parsed.hostname, PORTS[parsed.scheme] if port is None else port


def read_standins(plan: dict[str, Any]) -> dict[str, str]:
    """Take only plain origins, and never the real service as its own stand-in."""
    standins = plan["standins"]
    if not isinstance(standins, dict):
        raise ValueError("invalid stand-ins")
    for service, url in standins.items():
        parsed = urlsplit(url)
        if (
            not night.IDENTIFIER.fullmatch(service)
            or parsed.scheme not in PORTS
            or not parsed.hostname
            or parsed.username is not None
            or parsed.path not in {"", "/"}
            or parsed.query
            or parsed.fragment
        ):
            raise ValueError("invalid stand-in origin")
    for question in plan["questions"]:
        mirror = standins.get(question["service"])
        if mirror is not None and origin(mirror) == origin(question["url"]):
            raise ValueError("a stand-in is the real service")
    return standins


def mirrored(url: str, standin: str) -> str:
    """The question's address with only its origin replaced."""
    target = urlsplit(standin)
    return urlsplit(url)._replace(scheme=target.scheme, netloc=target.netloc, fragment="").geturl()


def real_answer(
    question: dict[str, Any], pause: Callable[[float], None]
) -> tuple[str, tuple[int, bytes] | None]:
    """Ask the real service as the night does. Give night.ask's kind and the last answer."""
    answers: list[tuple[int, str, bytes]] = []

    def keep(url, *request):
        # Only the question itself is an answer; the plain probe after a failure is not.
        if not request:
            return night.exchange(url)
        answers.clear()
        answers.append(night.exchange(url, *request))
        return answers[0]

    asked = {key: question[key] for key in ASKED if key in question}
    asked.update(status=question.get("status", 200), fields={})
    kind = night.ask(asked, time.time, pause, random.random, keep, lambda _: None)
    return kind, (answers[0][0], answers[0][2]) if answers else None


def mirror_differences(
    question: dict[str, Any], standin: str, status: int, real: object
) -> set[str] | None:
    """Ask the stand-in the same. None says that nothing could be compared."""
    method, body = question.get("method", night.GET), question.get("body")
    try:
        mirror_status, _, raw = night.exchange(mirrored(question["url"], standin), method, body)
    except (OSError, http.client.HTTPException, ValueError):
        return None
    found = set() if mirror_status == status else {"$status"}
    # The body of a limit answer is never read, so there is no form of it to compare.
    if mirror_status in night.LIMITS:
        return found
    readable, mirror = parse(raw)
    if not readable:
        return found | {"$"}
    try:
        sent = strings(body) | {value for _, value in parse_qsl(urlsplit(question["url"]).query)}
        return found | differences(real, mirror, sent)
    except RecursionError:
        return None


def compare(
    question: dict[str, Any], standin: str, pause: Callable[[float], None]
) -> tuple[str, str, list[str]]:
    """Give one question's kind, comparison and differing paths."""
    kind, answer = real_answer(question, pause)
    if kind == night.OUTAGE:
        return night.OUTAGE, night.UNKNOWN, []
    found = None
    if kind != night.UNKNOWN and answer is not None:
        status, raw = answer
        readable, real = parse(raw)
        if readable:
            found = mirror_differences(question, standin, status, real)
    if found is None:
        return night.UNKNOWN, night.UNKNOWN, []
    if found:
        return night.WRONG, DIFFERS, sorted(found)
    if status != question.get("status", 200):
        # Both agree, but not on the recorded question's answer: nothing was proven.
        return night.WRONG, night.UNKNOWN, []
    return night.RIGHT, night.RIGHT, []


def lay_out(
    plan: dict[str, Any], standins: dict[str, str], service: str | None
) -> tuple[list[dict[str, Any]], list[tuple[dict[str, Any], dict[str, Any]]]]:
    """Name every selected question as not compared, before the first one is asked."""
    recorded = [question["service"] for question in plan["questions"]]
    # A stand-in without a recorded question gets a row too: it was not compared.
    kinds = list(dict.fromkeys([*recorded, *standins])) if service is None else [service]
    rows, work = [], []
    for kind in kinds:
        row = {"service": kind, "result": night.UNKNOWN, "requests": []}
        rows.append(row)
        for question in plan["questions"]:
            if question["service"] == kind:
                entry = {
                    "question": question["question"],
                    "kind": night.UNKNOWN,
                    "comparison": night.UNKNOWN,
                    "fields": [],
                    "waits": [],
                }
                row["requests"].append(entry)
                work.append((question, entry))
    return rows, work


def ask_all(work: list, standins: dict[str, str], save: Callable[[], None]) -> None:
    """Compare one question after the other, keeping each result and each wait as it comes."""
    for question, entry in work:
        if (standin := standins.get(question["service"])) is None:
            continue

        def pause(wait, entry=entry):
            entry["waits"].append(wait)
            save()
            time.sleep(wait)

        entry["kind"], entry["comparison"], entry["fields"] = compare(question, standin, pause)
        save()


def run(source: Path, output: Path, service: str | None = None) -> str:
    """Compare the selected questions with one writer and a receipt that is unknown until done."""
    output = output.resolve()
    with output.with_name(output.name + ".lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if output == source.resolve():
            raise ValueError("the receipt would replace the plan")
        # Gone first: if the new receipt cannot be written, no old green one is left.
        output.unlink(missing_ok=True)
        receipt = {"start": time.time(), "end": None, "result": night.UNKNOWN, "services": []}
        save = partial(night.publish, output, receipt)
        save()
        if service is not None and not night.IDENTIFIER.fullmatch(service):
            raise ValueError("invalid service")
        plan = night.read_plan(source)
        standins = read_standins(plan)
        receipt.update({key: plan[key] for key in ("line", "commit", "sums")})
        receipt["services"], work = lay_out(plan, standins, service)
        save()
        ask_all(work, standins, save)
        end = time.time()
        # With a clock that went back nothing says when these answers were seen.
        if end >= receipt["start"]:
            for row in receipt["services"]:
                row["result"] = worst({entry["kind"] for entry in row["requests"]})
        receipt.update(end=end, result=worst({row["result"] for row in receipt["services"]}))
        save()
        report(receipt["services"])
        return receipt["result"]


def report(rows: list[dict[str, Any]]) -> None:
    """Name each service, question and field that is not green, and nothing else."""
    for row in rows:
        if not row["requests"]:
            sys.stderr.write(f"standin-compare: {row['service']}: no recorded question\n")
        for entry in row["requests"]:
            if entry["kind"] != night.RIGHT:
                fields = " " + ", ".join(entry["fields"]) if entry["fields"] else ""
                sys.stderr.write(
                    f"standin-compare: {row['service']}/{entry['question']}: "
                    f"{entry['kind']} ({entry['comparison']}){fields}\n"
                )


class Once(argparse.Action):
    """Refuse a flag that is given twice instead of taking the last one."""

    def __call__(self, parser, namespace, values, option_string=None):
        """Store the first value only."""
        if option_string in getattr(namespace, "given", set()):
            parser.error(f"{option_string} is given twice")
        namespace.given = {*getattr(namespace, "given", set()), option_string}
        setattr(namespace, self.dest, values)


def main() -> int:
    """Compare and say only by exit code and field names how it went."""
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--plan", type=Path, required=True, action=Once)
    parser.add_argument("--service", action=Once)
    parser.add_argument("--output", type=Path, default=Path("standin-compare.json"), action=Once)
    args = parser.parse_args()
    try:
        return 0 if run(args.plan, args.output, args.service) == night.RIGHT else 1
    except BlockingIOError:
        sys.stderr.write("standin-compare: a writer is already running\n")
    # A traceback could quote an address or an answer, so no error text is passed on.
    except Exception:  # noqa: BLE001
        sys.stderr.write("standin-compare: cannot read the plan or write the receipt\n")
    return 2


if __name__ == "__main__":
    sys.exit(main())
