#!/usr/bin/env python3
"""The Claude conformance suite against a real node (specs/DREAMFERENCE_RAGON_CLAUDE_API.md §10, CA10).

Puts every Claude row of the case table to a running node over HTTPS, by the same rules as the stub
run in `tests/test_claude_conformance.py`, and then checks what only a real model shows (CL-42): a
forced tool gets a fitting input, a stop sequence and a token limit are reported, a thinking block
verifies on its way back, and the token count is the engine's own. Nothing on the node is changed.

A row whose effect cannot be seen from outside, whose answer a healthy node does not give on demand
(an engine failure, a benchmark run), or for which the node would fetch an image from the web, is
counted as "not seen here", with its reason. It is never counted as agreeing; the stub run covers it.
So is an image that a node refuses as CL-20 asks, where the recipe of the platform (--platform) has no
image input. Everywhere else, and without --platform, a node that takes no images disagrees.

    RAGON_API_KEY=... claude_conformance_node.py [--url URL] [--ca FILE] [--counts N] [--out FILE]

Without RAGON_API_KEY the key is read from --key-file. Exit codes: 0 nothing disagrees, 1 the node
disagrees with the table or a check fails, 2 the run could not start (its one line says why).
"""

import argparse
import contextlib
import http.client
import json
import os
import re
import ssl
import sys
import time
from collections import Counter
from collections.abc import Callable, Iterator
from pathlib import Path
from typing import Any, Final
from urllib.parse import urlsplit

TESTS: Final = Path(__file__).resolve().parents[1] / "tests"
sys.path[:0] = [str(TESTS / "fixtures"), str(TESTS / "claude_api")]
import picture_recipe  # noqa: E402
import public_table  # noqa: E402

import conformance  # noqa: E402
from conformance import (  # noqa: E402
    ASK,
    KEY,
    MODEL,
    PICTURE,
    SIGNED,
    VERSION,
    Answers,
    Reply,
    Row,
    Rule,
)

LOOPBACK: Final = ("localhost", "127.0.0.1", "::1")
KEY_FILE: Final = Path("~/.config/dreamference/service-key")
TIMEOUT_S: Final = 600
SHORT: Final = 4  # tokens of an answer nobody reads
UNSEEN: Final = "not seen here"
EFFECT: Final = "whether the engine got the field cannot be seen from outside"
WEB: Final = "the node would fetch an image from the web for it"
UNPROVOKED: Final = "a healthy node does not give this answer on demand"
NO_IMAGES: Final = "no pictures by recipe, and the node refuses them as it should"
IMAGE: Final = '"type": "image"'
IMAGE_REFUSED: Final = re.compile(  # CL-20, as the suite puts an error no rule expects
    r"(refused without a rule|400 invalid_request_error): "
    r"The model this node serves on (.+) does not take images\."
)
# The system and machine that a node names in that refusal, for each platform of the public table.
NAMED: Final = {
    "dgx-spark": "Linux aarch64",
    "linux-amd": "Linux x86_64",
    "linux-rtx": "Linux x86_64",
    "windows-amd": "Windows AMD64",
    "windows-rtx": "Windows AMD64",
    "macos": "Darwin arm64",
}
# What only a failing engine, a benchmark run or a long silence brings about.
FAILURES: Final = frozenset(
    ("403", "429", "500", "503", "504", "529", "permission_error", "rate_limit_error")
    + ("api_error", "overloaded_error", "timeout_error", "retry-after", "ping", "error")
)
CITY: Final = {"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}
WEATHER: Final = {"name": "weather", "description": "The weather in a city.", "input_schema": CITY}
OFF: Final = {"thinking": {"type": "disabled"}}
COUNTING: Final = "Count from 1 to 20 in digits, separated by spaces. Write nothing else."


class SetupError(Exception):
    """The run cannot start; the message is the one line the user gets."""


class NodeConformance(conformance.Conformance):
    """Puts the rows to a node it knows only by its address."""

    def __init__(self, url: str, key: str, context: ssl.SSLContext | None) -> None:
        """Learn the node's model; refuses a node that does not speak the API.

        Args:
            url: The node's address.
            key: A key of an account on it.
            context: How its certificate is checked; None for plain HTTP.
        """
        super().__init__(None)
        self.address = urlsplit(url)
        self.key = key
        self.context = context
        self.model = MODEL
        self.takes_images = True  # by the recipe, never by the node's own word
        self.says_images: bool | None = None
        self.named = ""  # how a refusal names the platform under test
        self.sent = 0
        self.reasons: Counter[str] = Counter()
        self.start()

    def start(self) -> None:
        """Checks the address, the switch and the key before any row is asked."""
        try:
            status, _, listed = self.send("GET", "/v1/models", None, SIGNED)
        except (OSError, http.client.HTTPException) as error:
            raise SetupError(f"The node does not answer: {error}") from None
        if status == 200 and isinstance(listed, dict) and "has_more" not in listed:
            raise SetupError(
                "The node does not speak this API: turn on [features] claude_api there."
            )
        if status != 200 or not isinstance(listed, dict) or not listed["data"]:
            raise SetupError(f"The node lists no model (HTTP {status}).")
        self.model = str(listed["data"][0]["id"])
        listed_as = conformance.look(listed["data"][:1], "capabilities.image_input.supported")
        # The model list says no also for an engine that does not say, so that one is asked too.
        status, _, info = self.send("GET", "/model_info", None, SIGNED)
        said = status == http.HTTPStatus.OK and isinstance(info, dict)
        sees = info.get("has_image_understanding") if said else None
        if isinstance(sees, bool) and listed_as == ("present" if sees else "no"):
            self.says_images = sees
        status, _, answer = self.send("POST", "/v1/messages", ASK, SIGNED)
        if status in (401, 403):
            raise SetupError("The node refuses the key.")
        if status != 200:
            raise SetupError(f"The node's model does not answer: {self.error_of(answer)[1]}")

    # -- the way to the node -----------------------------------------------------------------------

    def client(self) -> http.client.HTTPConnection:
        """A connection to the node."""
        host, port = str(self.address.hostname), self.address.port
        if self.context is None:
            return http.client.HTTPConnection(host, port or 80, timeout=TIMEOUT_S)
        return http.client.HTTPSConnection(
            host, port or 443, timeout=TIMEOUT_S, context=self.context
        )

    def signed(self, headers: dict[str, str]) -> dict[str, str]:
        """The suite's own key as the node's; any other value goes out as it is."""
        return {
            name: self.key if value == KEY["x-api-key"] else value
            for name, value in headers.items()
        }

    def send(
        self, method: str, path: str, body: Any, headers: dict[str, str]
    ) -> tuple[int, dict[str, str], Any]:
        """Sends one request with the node's model and key in place of the suite's."""
        self.sent += 1
        if isinstance(body, dict):
            body = dict(body)
            if body.get("model") == MODEL:
                body["model"] = self.model
            if body.get("max_tokens") == ASK["max_tokens"]:
                body["max_tokens"] = SHORT
        return super().send(method, path.replace(MODEL, self.model), body, self.signed(headers))

    def ask(self, method: str, path: str, body: Any = None, headers: Any = None) -> Reply:
        """One request, or the answer it had before. What the engine was asked is not known."""
        headers = SIGNED if headers is None else headers
        key = (method, path, json.dumps(body), json.dumps(headers))
        if key not in self.replies:
            self.replies[key] = Reply(*self.send(method, path, body, headers), (key,))
        return self.replies[key]

    # -- what can be seen from outside -------------------------------------------------------------

    def effect(self, reply: Reply, without: Reply) -> str:
        """Served when the field changes the prompt's token count, else not seen."""
        counts = []
        for (key,) in (reply.asked, without.asked):
            body, headers = json.loads(key[2]), json.loads(key[3])
            counted = self.ask("POST", "/v1/messages/count_tokens", body, headers)
            counts.append(counted.body if counted.status == 200 else None)
        return "served" if None not in counts and counts[0] != counts[1] else UNSEEN

    def verdict(self, rule: Rule, row: Row) -> str:
        """What the node does with a row, or that this run cannot see it."""
        if PICTURE in rule.block:
            self.reasons[WEB] += 1
            return UNSEEN
        seen = super().verdict(rule, row)
        if not self.takes_images and IMAGE in rule.block + rule.send:
            if refusal := IMAGE_REFUSED.fullmatch(seen):
                if refusal[2] != self.named:
                    return f"{seen} The platform under test is {self.named}."
                self.reasons[NO_IMAGES] += 1
                return UNSEEN
            if row.target == "partly" and seen != "refused":
                return f"{seen}, though its recipe takes no images"
        if seen == UNSEEN:
            self.reasons[EFFECT] += 1
        elif seen == "absent" and rule.problem(row, seen) and self.unprovoked(row):
            self.reasons[UNPROVOKED] += 1
            return UNSEEN
        return seen

    def images_problem(self) -> str:
        """What is wrong with what the node says of its image input; empty when it fits the recipe."""
        if self.says_images is None:
            return "The node does not say whether its model takes images."
        if self.says_images is self.takes_images:
            return ""
        if self.takes_images:
            return "The recipe takes images, but the node says its model takes none."
        return "The recipe takes no images, but the node says its model takes them."

    def unprovoked(self, row: Row) -> bool:
        """Whether a missing answer is one the node had no occasion for.

        A field that is missing where its neighbours are there is a disagreement.
        """
        if FAILURES & {row.case, row.scope, *row.case.split(":")}:
            return True
        if row.kind == "stop-reason" or "stop_reason.=" in row.plain:
            return True
        holder, _, last = row.plain.rpartition(".")
        if row.kind != "response" or not holder:
            return False
        if last.startswith("<"):
            return True  # a kind of block the model did not write; the checks ask for the main ones
        said = self.answers.events if "<Raw" in row.plain else self.answers.messages
        return conformance.look(list(said), holder) != "present"

    def make_answers(self) -> Answers:
        """Has the model give each kind of answer it gives on demand."""
        said = Answers()
        for stream in (False, True):
            for fields in self.prompts():
                self.take(said, ASK | fields | {"stream": stream})
        self.take(said, ASK | {"model": "unknown"})
        self.take(said, ASK | {"max_tokens": 0})
        self.take(said, ASK, VERSION)  # no credential
        said.errors.append(self.too_large())
        return said

    @staticmethod
    def prompts() -> Iterator[dict[str, Any]]:
        """What makes a model write text, thinking and a call, and stop for each reason."""

        def say(text: str) -> dict[str, Any]:
            return {"messages": [{"role": "user", "content": text}]}

        yield say("Reply with exactly: pong") | OFF | {"max_tokens": 256}
        thinking = {"type": "enabled", "budget_tokens": 1024}
        yield say("What is 17 times 23?") | {"max_tokens": 4096, "thinking": thinking}
        choice = {"type": "tool", "name": "weather"}
        tools = {"tools": [WEATHER], "tool_choice": choice, "max_tokens": 512}
        yield say("What is the weather in Oslo?") | OFF | tools
        yield say(COUNTING) | OFF | {"max_tokens": 8}
        yield say(COUNTING) | OFF | {"max_tokens": 256, "stop_sequences": ["7"]}

    # -- what only a real model shows (CL-42) ------------------------------------------------------

    def checks(self, counts: int) -> dict[str, str]:
        """What is wrong with each check; empty when it holds.

        Args:
            counts: How many prompts the token count is compared on.
        """
        asked: dict[str, Callable[[], str]] = {
            "a text answer": self.check_text,
            "a forced tool gets a fitting input": self.check_tool,
            "the token limit is kept and reported": self.check_limit,
            "a stop sequence is reported": self.check_stop,
            "a thinking block verifies on its way back": self.check_thinking,
            f"the token count is the engine's ({counts} prompts)": lambda: self.check_counts(
                counts
            ),
        }
        found = {}
        for name, check in asked.items():
            try:
                found[name] = check()
            except (KeyError, IndexError, TypeError, ValueError) as error:
                found[name] = f"an answer of another shape ({type(error).__name__}: {error})"
        return found

    def told(self, index: int) -> list[dict[str, Any]]:
        """The plain and the streamed answer to one of the prompts, as messages."""
        body = ASK | list(self.prompts())[index]
        out = []
        for stream in (False, True):
            status, _, answer = self.send("POST", "/v1/messages", body | {"stream": stream}, SIGNED)
            if status != 200:
                raise ValueError(f"HTTP {status} {self.error_of(answer)[1]}")
            out.append(self.gathered(answer) if stream else answer)
        return out

    @staticmethod
    def gathered(events: list[dict[str, Any]]) -> dict[str, Any]:
        """A stream's events as the message they make."""
        message: dict[str, Any] = {}
        blocks: list[dict[str, Any]] = []
        pieces: list[str] = []
        names = {"text_delta": "text", "thinking_delta": "thinking", "signature_delta": "signature"}
        for event in events:
            kind = event["type"]
            if kind == "message_start":
                message = dict(event["message"])
            elif kind == "content_block_start":
                blocks.append(dict(event["content_block"]))
                pieces = []
            elif kind == "content_block_delta" and event["delta"]["type"] == "input_json_delta":
                pieces.append(event["delta"]["partial_json"])
            elif kind == "content_block_delta" and event["delta"]["type"] in names:
                name = names[event["delta"]["type"]]
                blocks[-1][name] = blocks[-1].get(name, "") + event["delta"][name]
            elif kind == "content_block_stop" and blocks[-1]["type"] == "tool_use":
                blocks[-1]["input"] = json.loads("".join(pieces) or "{}")
            elif kind == "message_delta":
                message |= event["delta"]
                message["usage"] = message["usage"] | event["usage"]
            elif kind == "error":
                raise ValueError(event["error"]["message"])
        return message | {"content": blocks}

    @staticmethod
    def text_of(message: dict[str, Any]) -> str:
        """The text blocks of a message."""
        return "".join(block["text"] for block in message["content"] if block["type"] == "text")

    def check_text(self) -> str:
        """Both answers have text and end by themselves."""
        for message in self.told(0):
            if not self.text_of(message).strip() or message["stop_reason"] != "end_turn":
                return f"text {self.text_of(message)[:40]!r}, stop_reason {message['stop_reason']}"
        return ""

    def check_tool(self) -> str:
        """The forced tool is called, with the input its schema asks for."""
        for message in self.told(2):
            calls = [block for block in message["content"] if block["type"] == "tool_use"]
            if [call["name"] for call in calls] != ["weather"] or message[
                "stop_reason"
            ] != "tool_use":
                return f"{len(calls)} calls, stop_reason {message['stop_reason']}"
            if not isinstance(calls[0]["input"].get("city"), str):
                return f"input {calls[0]['input']}"
        return ""

    def check_limit(self) -> str:
        """An answer cut at its limit says so and is not longer."""
        for message in self.told(3):
            spent = message["usage"]["output_tokens"]
            if message["stop_reason"] != "max_tokens" or spent > 8:
                return f"stop_reason {message['stop_reason']} after {spent} of 8 tokens"
        return ""

    def check_stop(self) -> str:
        """An answer that met the sequence names it and does not hold it."""
        for message in self.told(4):
            said = message["stop_reason"], message["stop_sequence"]
            if said != ("stop_sequence", "7") or "7" in self.text_of(message):
                return f"stop_reason, stop_sequence {said}, text {self.text_of(message)[:40]!r}"
        return ""

    def check_thinking(self) -> str:
        """A block comes back unnoticed as it was made, and is dropped by name when changed."""
        for message in self.told(1):
            thoughts = [block for block in message["content"] if block["type"] == "thinking"]
            if not thoughts or not thoughts[0]["thinking"]:
                return "no thinking block"
            changed = [thoughts[0] | {"thinking": thoughts[0]["thinking"] + "."}]
            for blocks, dropped in ((thoughts[:1], False), (changed, True)):
                turns = [
                    {"role": "user", "content": "What is 17 times 23?"},
                    {"role": "assistant", "content": [*blocks, {"type": "text", "text": "391"}]},
                    {"role": "user", "content": "And times 2?"},
                ]
                reply = self.ask("POST", "/v1/messages", ASK | {"messages": turns})
                if reply.status != 200:
                    return f"HTTP {reply.status} {self.error_of(reply.body)[1]}"
                if (reply.named("thinking") == "ignored") is not dropped:
                    return (
                        f"{'a changed' if dropped else 'its own'} block: {reply.compat or 'kept'}"
                    )
        return ""

    def check_counts(self, counts: int) -> str:
        """The count of a prompt is what the engine then says it read."""
        wrong = []
        for number in range(counts):
            text = " ".join(f"word{number * step}" for step in range(1 + number * 7 % 97))
            fields = {"messages": [{"role": "user", "content": text}]}
            fields |= {"system": f"Rule {number}."} if number % 2 else {}
            fields |= {"tools": [WEATHER]} if number % 3 == 0 else {}
            counted = self.ask("POST", "/v1/messages/count_tokens", ASK | fields)
            answer = self.ask("POST", "/v1/messages", ASK | fields)
            if counted.status != 200 or answer.status != 200:
                return f"HTTP {counted.status} for the count, {answer.status} for the answer"
            usage = answer.body["usage"]
            read = sum(
                usage.get(name) or 0
                for name in (
                    "input_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                )
            )
            if counted.body["input_tokens"] != read:
                wrong.append(f"{counted.body['input_tokens']} counted, {read} read")
        return f"{len(wrong)} of {counts} differ, first: {wrong[0]}" if wrong else ""


def tls_of(url: str, ca: Path | None) -> ssl.SSLContext | None:
    """How the node's certificate is checked: with its own CA, which a loopback node hands out."""
    address = urlsplit(url)
    if address.scheme not in ("http", "https") or not address.hostname:
        raise SetupError(f"Not an address of a node: {url}")
    if address.scheme == "http":
        if address.hostname not in LOOPBACK:
            raise SetupError("Use https: the key would go over the network in the clear.")
        return None
    try:
        if ca is not None:
            return ssl.create_default_context(cafile=str(ca))
        if address.hostname not in LOOPBACK:
            return ssl.create_default_context()
        first = ssl.create_default_context()
        first.check_hostname, first.verify_mode = False, ssl.CERT_NONE
        client = http.client.HTTPSConnection(
            address.hostname, address.port or 443, timeout=30, context=first
        )
        with contextlib.closing(client):
            client.request("GET", "/ragon/v1/ca.pem")
            return ssl.create_default_context(cadata=client.getresponse().read().decode())
    except (OSError, ValueError, http.client.HTTPException) as error:
        raise SetupError(f"No certificate to check the node with: {error}") from None


def key_of(file: Path) -> str:
    """The key from the environment or a file; it is never shown."""
    if key := os.environ.get("RAGON_API_KEY", "").strip():
        return key
    try:
        return file.expanduser().read_text(encoding="utf-8").strip()
    except OSError:
        raise SetupError(f"Set RAGON_API_KEY, or give --key-file: {file} cannot be read.") from None


def recipe_of(platform: str | None, memory_gb: int | None) -> bool:
    """Whether the node must take images: always, but where its platform's recipe says it does not."""
    try:
        return platform is None or picture_recipe.takes_images(platform, memory_gb)
    except ImportError as error:
        raise SetupError(f"--platform needs the packages of this checkout: {error}") from None


def run(
    suite: NodeConformance, counts: int, platform: str | None = None, memory_gb: int | None = None
) -> dict[str, Any]:
    """Puts every row and check to the node; the report as a record."""
    begun = time.monotonic()
    suite.takes_images = recipe_of(platform, memory_gb)
    suite.named = NAMED.get(platform or "", "")
    rules = conformance.load_rules()
    verdicts: dict[tuple[str, ...], tuple[str, str, bool]] = {}
    tally: Counter[str] = Counter()
    observed: set[public_table.Key] = set()
    unobserved: set[public_table.Key] = set()
    for row in conformance.load_rows():
        key = (row.place, row.scope, row.kind, row.plain, row.target)
        if key not in verdicts:
            rule = next((rule for rule in rules if rule.match(row)), None)
            seen = suite.verdict(rule, row) if rule else ""
            problem = rule.problem(row, seen) if rule else f"{row}: no rule in cases.toml"
            matches_status = bool(rule and (not rule.today or seen == rule.today))
            verdicts[key] = (seen, "" if seen == UNSEEN else problem, matches_status)
        seen, problem, matches_status = verdicts[key]
        if platform:
            if seen != UNSEEN and not problem and matches_status:
                observed.add(public_table.field_key(row))
            else:
                unobserved.add(public_table.field_key(row))
        tally["disagree" if problem else UNSEEN if seen == UNSEEN else "agree"] += 1
    checks = suite.checks(counts)
    report: dict[str, Any] = {
        "rows": dict(tally),
        "disagreements": [
            *filter(None, [suite.images_problem()]),  # first: it explains the image rows
            *sorted({problem for _, problem, _ in verdicts.values() if problem}),
        ],
        UNSEEN: dict(suite.reasons),
        "checks": checks,
        "requests": suite.sent,
        "seconds": round(time.monotonic() - begun),
    }
    if platform:
        report.update(
            platform=platform,
            model=suite.model,
            inventory_sha256=public_table.inventory_digest(),
            observed_fields=sorted(observed - unobserved),
            images={
                "recipe": suite.takes_images,
                "node": suite.says_images,
                "memory_gb": memory_gb,
            },
        )
    return report


def main(argv: list[str] | None = None) -> int:
    """Runs the suite as the command line asks."""
    parser = argparse.ArgumentParser(description="The Claude conformance suite against a node.")
    parser.add_argument("--url", default="https://localhost:8000", help="the node's address")
    parser.add_argument(
        "--ca", type=Path, help="the node's CA; a loopback node hands it out itself"
    )
    parser.add_argument("--key-file", type=Path, default=KEY_FILE)
    parser.add_argument(
        "--counts", type=int, default=100, help="prompts to compare token counts on"
    )
    parser.add_argument("--out", type=Path, help="write the whole report here, as JSON")
    parser.add_argument(
        "--platform",
        choices=public_table.PLATFORMS,
        help="record observed fields for the native proof column",
    )
    parser.add_argument(
        "--memory-gb", type=int, help="a Mac node's memory, which picks its recipe (default: 128)"
    )
    args = parser.parse_args(argv)
    if args.platform and not args.out:
        parser.error("--platform requires --out for the native proof record")
    if args.memory_gb is not None and args.platform != "macos":
        parser.error("--memory-gb picks the recipe of --platform macos only")
    try:
        suite = NodeConformance(args.url, key_of(args.key_file), tls_of(args.url, args.ca))
        report = run(suite, args.counts, args.platform, args.memory_gb)
    except SetupError as error:
        print(error, file=sys.stderr)
        return 2
    except (OSError, http.client.HTTPException) as error:
        print(f"The node stopped answering: {error}", file=sys.stderr)
        return 2
    if args.out:
        args.out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for line in report["disagreements"][:40]:
        print(line)
    for name, problem in report["checks"].items():
        print(f"{'FAIL' if problem else 'ok'}: {name}{': ' * bool(problem)}{problem}")
    rows = report["rows"]
    print(
        f"{rows.get('agree', 0)} rows agree, {rows.get('disagree', 0)} disagree, "
        f"{rows.get(UNSEEN, 0)} {UNSEEN}; {report['requests']} requests, {report['seconds']} s"
    )
    for reason, count in report[UNSEEN].items():
        print(f"{UNSEEN}: {reason} ({count} kinds of rows)")
    return 1 if report["disagreements"] or any(report["checks"].values()) else 0


if __name__ == "__main__":
    sys.exit(main())
