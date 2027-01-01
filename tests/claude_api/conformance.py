"""The Claude conformance suite: the case table against a node (RAGON_CLAUDE_API §10, row CA10).

`fixtures/gate_ca0/cases.tsv` says for every route, field, block, event, header and error of the
public reference what the node is to do with it. `cases.toml` says how each group of those rows is
put to the node and what must be seen. This module does the asking: a row's verdict is read from
the answer, its headers and its events; what the engine was asked tells an effect from none.
"""

import contextlib
import csv
import http.client
import json
import re
import time
import tomllib
from collections.abc import Callable, Iterable, Iterator
from dataclasses import dataclass, field
from functools import cache
from pathlib import Path
from string import Template
from typing import Any, Final

from recorded_engine import MODEL, chunks, completion

TESTS: Final = Path(__file__).resolve().parents[1]
FIXTURES: Final = TESTS / "fixtures" / "gate_ca0"
RULES: Final = Path(__file__).with_name("cases.toml")
VERSION: Final = {"anthropic-version": "2023-06-01"}
KEY: Final = {"x-api-key": "sk-ragon-test"}  # which `test_model_gate_claude.Gate` knows
SIGNED: Final = VERSION | KEY
WRONG_KEY: Final = "sk-ragon-wrong"  # which the suite's gate knows to be refused
PICTURE: Final = "http://example.com/a.png"  # the image given by URL; no run fetches it there
ASK: Final = {"model": MODEL, "max_tokens": 64, "messages": [{"role": "user", "content": "ping"}]}
WEATHER: Final = {"name": "weather", "input_schema": {"type": "object"}}
SERVED_SCOPES: Final = {
    "POST /v1/messages": "messages",
    "POST /v1/messages/count_tokens": "count_tokens",
    "GET /v1/models": "models",
    "GET /v1/models/{model_id}": "model",
}
ROUTE: Final = re.compile(r"[A-Z]+ /")
CLIENT_VALUES: Final = {
    "accept": "application/json",
    "accept-encoding": "gzip, deflate",
    "anthropic-beta": "effort-2025-11-24",
    "anthropic-version": "2026-10-21",
    "authorization": f"Bearer {WRONG_KEY}",
    "content-type": "application/json",
    "x-api-key": WRONG_KEY,
}
# What may be seen for each target of the table.
ALLOWED: Final[dict[str, set[str]]] = {
    "works": {"served", "checked", "mapped", "answered", "present", "null", "refused"},
    "partly": {"served", "mapped", "ignored", "answered", "refused", "present", "null", "no"}
    | {"absent"},
    "not supported": {"ignored", "answered", "refused", "not_found", "absent", "null", "no"},
}


@dataclass(frozen=True)
class Row:
    """One row of the case table in one scope."""

    scope: str
    kind: str
    case: str
    target: str

    @property
    def place(self) -> str:
        """The scope's short name in `cases.toml`."""
        if ROUTE.match(self.scope):
            return SERVED_SCOPES.get(self.scope.partition("?")[0], "route")
        return self.scope

    @property
    def plain(self) -> str:
        """The case with the beta and the standard name of a type made one."""
        return self.case.replace("<Beta", "<")


@dataclass(frozen=True)
class Rule:
    """How a group of rows is asked and what must be seen."""

    scope: str
    kind: str
    case: str
    target: str
    expect: tuple[str, ...]
    see: str = "field"
    send: str = "{}"
    without: str = "{}"
    block: str = ""
    bare: str = ""
    name: str = ""
    says: str = ""
    version: str = VERSION["anthropic-version"]
    today: str = ""
    why: str = ""

    def __post_init__(self) -> None:
        """Refuses a rule that contradicts itself or leaves a gap unexplained."""
        unfit = set(self.expect) - set.intersection(
            *(ALLOWED[one] for one in self.target.split("|"))
        )
        assert self.expect and not unfit, f"{self}: {unfit} is no verdict for {self.target}"
        assert bool(self.today) == bool(self.why), f"{self}: a gap needs `today` and `why`"
        assert re.fullmatch(r"\d*", self.why), f"{self}: whose gap is it?"
        assert self.today not in self.expect, f"{self}: this is no gap"
        assert "refused" not in (*self.expect, self.today) or self.says, f"{self}: says what?"

    def covers(self, row: Row) -> bool:
        """Whether the rule is for rows of this place, kind and target, whatever their case."""
        about = ((self.scope, row.place), (self.kind, row.kind), (self.target, row.target))
        return all(re.fullmatch(wanted, got) for wanted, got in about)

    def match(self, row: Row) -> re.Match[str] | None:
        """The match of the row's case; None when the rule is not for this row."""
        if not self.covers(row):
            return None
        return re.fullmatch(self.case, row.plain)

    def problem(self, row: Row, verdict: str) -> str:
        """What is wrong with a row's verdict; empty when table, rule and node agree."""
        if verdict in self.expect or verdict == self.today:
            return ""
        at = f"{row.scope} | {row.kind} | {row.case}"
        return f"{at}: {row.target}, expected {'/'.join(self.expect)}, seen: {verdict}"


def load_rows(cases: Path = FIXTURES / "cases.tsv") -> list[Row]:
    """The Claude rows of the case table, one a scope."""
    with (FIXTURES / "scopes.tsv").open(encoding="utf-8", newline="") as file:
        scopes = {row["scope_id"]: row["scope"] for row in _table(file)}
    with cases.open(encoding="utf-8", newline="") as file:
        return [
            Row(scopes[scope], row["kind"], row["case"], row["target"])
            for row in _table(file)
            if row["vendor"] == "claude"
            for scope in row["scope_ids"].split(",")
        ]


def _table(file: Iterable[str]) -> csv.DictReader:
    return csv.DictReader(file, delimiter="\t", quoting=csv.QUOTE_NONE)


def load_rules(path: Path = RULES) -> list[Rule]:
    """The rules in their order; the first that matches a row is the row's."""
    record = tomllib.loads(path.read_text(encoding="utf-8"))
    return [Rule(**{**rule, "expect": tuple(rule["expect"])}) for rule in record["rule"]]


class RuleFinder:
    """Finds each row's rule without asking every rule about every row: the table is long."""

    def __init__(self, rules: list[Rule]) -> None:
        """Takes the rules in their order."""
        self.rules = rules
        self.covering: dict[tuple[str, str, str], list[Rule]] = {}

    def find(self, row: Row) -> Rule | None:
        """The first rule that matches the row; None for a row no rule knows."""
        about = (row.place, row.kind, row.target)
        if about not in self.covering:
            self.covering[about] = [rule for rule in self.rules if rule.covers(row)]
        return next((rule for rule in self.covering[about] if rule.match(row)), None)


@cache
def types() -> dict[str, str]:
    """The `type` value of each named type that its name alone does not give."""
    return tomllib.loads(RULES.read_text(encoding="utf-8"))["types"]


def type_value(name: str) -> str:
    """The `type` value a named type of the reference has on the wire."""
    if name in types():
        return types()[name]
    name = re.sub(r"^Raw|^Request(?=[A-Z])|Param$", "", name)
    name = re.sub(r"(Block|Event)$", "", name)
    return re.sub(r"(?<=[a-z0-9])(?=[A-Z])|(?<=[A-Z])(?=[A-Z][a-z])", "_", name).lower()


def look(values: list[Any], path: str) -> str:
    """Whether a path of the table is in these JSON values: present, null, no, malformed or absent.

    A capability says yes or no by a boolean alone; any other value of one is malformed.
    """
    found = values
    for step in re.findall(r"<[^>]+>|=.*|[^.]+", path):
        if step.startswith("="):
            said = [value if isinstance(value, str) else json.dumps(value) for value in values]
            return "present" if step[1:] in said else "absent"
        if step in ("<Message>", "<MessageTokensCount>", "<ModelInfo>"):
            continue
        if values and all(value is None for value in values):
            return "null"
        records = [value for value in values if isinstance(value, dict)]
        if step.startswith("<"):
            values = [record for record in records if record.get("type") == type_value(step[1:-1])]
            continue
        found = [record[step] for record in records if step in record]
        values = [one for value in found for one in (value if isinstance(value, list) else [value])]
    if not values:
        return "absent"
    if all(value is None for value in values):
        return "null"
    return _capability(found) if "capabilities" in path else "present"


def _capability(values: list[Any]) -> str:
    """What capabilities, or objects with others inside them, say: present, no or malformed."""
    if not all(_is_capability(value) for value in values):
        return "malformed"
    return "no" if all(_says_no(value) for value in values) else "present"


def _is_capability(value: object) -> bool:
    """Whether a value is a boolean or null, or an object with only such values inside it."""
    if isinstance(value, dict):
        return all(_is_capability(inner) for inner in value.values())
    return value is None or isinstance(value, bool)


def _says_no(value: object) -> bool:
    """Whether a capability, or one with others inside it, is only ever refused."""
    if isinstance(value, dict):
        return bool(value) and all(_says_no(inner) for inner in value.values())
    return value is False


@dataclass
class Answers:
    """Everything the node said while the suite made it give each kind of answer."""

    messages: list[dict[str, Any]] = field(default_factory=list)
    events: list[dict[str, Any]] = field(default_factory=list)
    errors: list[tuple[int, dict[str, Any]]] = field(default_factory=list)
    headers: set[str] = field(default_factory=set)


@dataclass(frozen=True)
class Reply:
    """One answer and what the engine was asked for it (None when it was not asked)."""

    status: int
    headers: dict[str, str]
    body: Any
    asked: Any

    @property
    def compat(self) -> str:
        """What the node said it ignored or mapped."""
        return self.headers.get("ragon-compat", "")

    def named(self, name: str) -> str:
        """The verb `ragon-compat` has for a name; empty when it does not say it."""
        for part in filter(None, self.compat.split("; ")):
            verb, _, names = part.partition("=")
            if name in names.split(","):
                return verb
        return ""


class Conformance:
    """Puts the rows to one running gate, each different request once."""

    def __init__(self, gate: Any) -> None:
        """Start with nothing asked.

        Args:
            gate: A `test_model_gate_claude.Gate` with the switch on.
        """
        self.gate = gate
        self.replies: dict[tuple[str, ...], Reply] = {}
        self.said: Answers | None = None
        self.sights: dict[str, Callable[[Rule, Row, dict[str, str]], str]] = {
            "field": self.see_field,
            "header": self.see_header,
            "client header": self.see_client_header,
            "query": self.see_query,
            "route": self.see_route,
            "body": self.see_body,
            "event": self.see_event,
            "error": self.see_error,
            "answer header": self.see_answer_header,
        }

    def verdict(self, rule: Rule, row: Row) -> str:
        """What the node does with a row, as its rule asks it."""
        found = rule.match(row)
        assert found is not None
        groups = {key: value or "" for key, value in found.groupdict().items()}
        groups |= {"turn": groups.get("turn", "").lower()}
        if "type" in groups:
            groups["type"] = type_value(groups["type"])
        return self.sights[rule.see](rule, row, groups)

    # -- asking --------------------------------------------------------------------------------

    def ask(self, method: str, path: str, body: Any = None, headers: Any = None) -> Reply:
        """One request, or the answer it had before."""
        headers = SIGNED if headers is None else headers
        key = (method, path, json.dumps(body), json.dumps(headers))
        if key not in self.replies:
            engine = self.gate.engine
            before = len(engine.generated), len(engine.counted)
            status, got, answer = self.send(method, path, body, headers)
            asked = [*engine.generated[before[0] :], *engine.counted[before[1] :]]
            self.replies[key] = Reply(status, got, answer, asked[-1] if asked else None)
        return self.replies[key]

    def client(self) -> http.client.HTTPConnection:
        """A connection to the gate."""
        return http.client.HTTPConnection("127.0.0.1", self.gate.port, timeout=20)

    def signed(self, headers: dict[str, str]) -> dict[str, str]:
        """The headers as this gate gets them; a run on a node puts that node's key in."""
        return headers

    def send(
        self, method: str, path: str, body: Any, headers: dict[str, str]
    ) -> tuple[int, dict[str, str], Any]:
        """Sends one request: its status, its headers, its JSON body or the events of its stream."""
        client = self.client()
        client.request(method, path, None if body is None else json.dumps(body), headers)
        answer = client.getresponse()
        text = answer.read().decode()
        client.close()
        got = {name.lower(): value for name, value in answer.getheaders()}
        if "event-stream" in got.get("content-type", ""):
            data = [line[6:] for line in text.splitlines() if line.startswith("data: ")]
            return answer.status, got, [json.loads(line) for line in data]
        record = None
        with contextlib.suppress(ValueError):  # another server's own error page
            record = json.loads(text)
        return answer.status, got, record

    def see_field(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A request field: served, mapped, ignored, silent (neither named nor used), refused."""
        path = row.scope.partition(" ")[2]
        headers = {"anthropic-version": rule.version} | KEY
        if "$signature" in rule.block:
            groups = groups | self.thought
        sent, plain = self.fields(rule, groups)
        reply = self.ask("POST", path, ASK | sent, headers)
        if reply.status != 200:
            return self.refusal(rule, reply)
        for name in Template(rule.name).substitute(groups).split("|"):
            if verb := reply.named(name):
                return verb
        without = self.ask("POST", path, ASK | plain, headers)
        if not rule.name and reply.compat != without.compat:
            return f"named without a rule: {reply.compat}"
        return self.effect(reply, without)

    def effect(self, reply: Reply, without: Reply) -> str:
        """Whether a field that is not named changed what the engine was asked."""
        return "silent" if without.asked == reply.asked else "served"

    @staticmethod
    def fields(rule: Rule, groups: dict[str, str]) -> tuple[dict[str, Any], dict[str, Any]]:
        """The request's fields with the case in them, and without it."""

        def read(text: str) -> Any:
            return json.loads(Template(text).substitute(groups)) if text else None

        if not rule.block:
            return read(rule.send), read(rule.without)
        first, last = ({"role": "user", "content": text} for text in ("ping", "end"))
        turn = {"role": groups["turn"], "content": [read(rule.block)]}
        bare = [{**turn, "content": [read(rule.bare)]}] if rule.bare else []
        return {"messages": [first, turn, last]}, {"messages": [first, *bare, last]}

    def refusal(self, rule: Rule, reply: Reply) -> str:
        """An error answer's verdict; one with other words than the rule's says what it was."""
        kind, said = self.error_of(reply.body)
        if (reply.status, kind) == (404, "not_found_error"):
            return "not_found"
        if (reply.status, kind) == (400, "invalid_request_error") and rule.says in said:
            return "refused" if rule.says else f"refused without a rule: {said}"
        return f"{reply.status} {kind}: {said}"

    @staticmethod
    def error_of(body: Any) -> tuple[str, str]:
        """The type and sentence of an error in the API's shape; empty for another shape."""
        if not isinstance(body, dict) or body.get("type") != "error" or "request_id" not in body:
            return "", ""
        return str(body["error"]["type"]), str(body["error"]["message"])

    def see_header(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A request header: answered, or named, or refused."""
        headers = SIGNED | json.loads(Template(rule.send).substitute(groups))
        reply = self.ask("POST", "/v1/messages", ASK, headers)
        if reply.status != 200:
            return self.refusal(rule, reply)
        return reply.named(groups.get("name", "")) or "answered"

    def see_client_header(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A header a client sends, with the value it was recorded to send, or one of its kind."""
        name = groups["head"]
        if name in ("connection", "content-length", "host"):  # the connection's own
            return self.see_header(rule, row, groups)
        said = CLIENT_VALUES.get(name, "x")
        method, path = (
            ("GET", "/v1/models") if row.place in ("models", "model") else ("POST", "/v1/messages")
        )
        reply = self.ask(method, path, None if method == "GET" else ASK, SIGNED | {name: said})
        if (reply.status, self.error_of(reply.body)[0]) == (401, "authentication_error"):
            return "checked"
        return "answered" if reply.status == 200 else self.refusal(rule, reply)

    def see_query(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A query field or path name of the model list: served when it changes the answer."""
        path = row.scope.partition(" ")[2].partition("?")[0]
        shown = self.ask("GET", path.replace("{model_id}", MODEL))
        path = path.replace("{model_id}", "{}").format(*([rule.send] if "{" in path else []))
        reply = self.ask("GET", path if "{model_id}" in row.scope else f"{path}?{rule.send}")
        if reply.status != 200:
            return self.refusal(rule, reply)
        return "served" if reply.body != shown.body else "silent"

    def see_route(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A route the node lacks: `not_found` when its error names it in the API's shape."""
        method, _, path = row.scope.partition(" ")
        path = re.sub(r"\{\w+\}", "x1", path.replace("{model_id}", MODEL))
        body = ASK if row.place == "count_tokens" else {}
        reply = self.ask(method, path, None if method == "GET" else body)
        kind, said = self.error_of(reply.body)
        if (reply.status, kind) == (404, "not_found_error") and path.partition("?")[0] in said:
            return "not_found"
        if reply.status == 200:
            return "answered"
        return f"{reply.status} {kind}" if kind else "another shape"

    # -- reading what was said -----------------------------------------------------------------

    @property
    def answers(self) -> Answers:
        """Every kind of answer, made once."""
        if self.said is None:
            self.said = self.make_answers()
        return self.said

    @property
    def thought(self) -> dict[str, str]:
        """The thinking of one of the node's own answers and its signature, as JSON has them."""
        thoughts = (
            {"thought": json.dumps(block["thinking"])[1:-1], "signature": block["signature"]}
            for message in self.answers.messages
            for block in message["content"]
            if block["type"] == "thinking"
        )
        return next(thoughts, {"thought": "b", "signature": ""})

    def see_body(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A field of an answer: present, null, no or absent."""
        path = row.scope.partition(" ")[2].partition("?")[0]
        if row.place in ("models", "model"):
            return look([self.ask("GET", path.replace("{model_id}", MODEL)).body], row.plain)
        if row.place == "count_tokens":
            return look([self.ask("POST", path, ASK).body], row.plain)
        if row.place == "HTTP error":
            return look([body for _, body in self.answers.errors], row.plain)
        streamed = "<Raw" in row.plain
        return look(self.answers.events if streamed else self.answers.messages, row.plain)

    def see_event(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """An event or delta kind, a stop reason, or a field of one."""
        events = self.answers.events
        parts = [*events, *(event["delta"] for event in events if "delta" in event)]
        if row.kind == "stop-reason":
            return look([*parts, *self.answers.messages], f"stop_reason.={row.case}")
        kind = row.case if row.kind == "event" else row.scope
        parts = [part for part in parts if part.get("type") == kind]
        return look(parts, "type" if row.kind == "event" else row.case)

    def see_error(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """An error the node gives: its status and type, or its code anywhere in the error."""
        status, _, name = row.case.rpartition(":")
        for got, body in self.answers.errors:
            words = {body["error"]["type"], body["error"].get("code")}
            words |= set((body["error"].get("details") or {}).values())
            if name in words and status in ("", str(got)):
                return "present"
        return "absent"

    def see_answer_header(self, rule: Rule, row: Row, groups: dict[str, str]) -> str:
        """A header of an answer."""
        return "present" if row.case in self.answers.headers else "absent"

    def make_answers(self) -> Answers:
        """Makes the gate give each kind of message, stream and error once."""
        said = Answers()
        for stream in (False, True):
            for answer, fields in self.scripts(stream):
                self.gate.engine.queue(answer)
                self.take(said, ASK | fields | {"stream": stream})
        self.gate.engine.queue([*chunks({"content": "a"})[:1], None])  # breaks off
        self.take(said, ASK | {"stream": True})
        self.take(said, ASK | {"model": "unknown"})
        self.take(said, ASK | {"max_tokens": 0})
        for status in (429, 500, 503, 504):
            self.gate.engine.queue({"error": {"message": "words"}}, status)
            self.take(said, ASK)
        for name, record in self.refusing_states():
            file = self.gate.state / name
            file.write_text(json.dumps(record))
            try:
                self.take(said, ASK)
            finally:
                file.unlink()
        self.take(said, ASK, VERSION)  # no credential
        said.errors.append(self.too_large())
        return said

    @staticmethod
    def scripts(stream: bool) -> Iterator[tuple[Any, dict[str, Any]]]:
        """The engine's answers that show every block and stop reason, and what asks for them."""
        make = (lambda message, **more: chunks(message, **more)) if stream else completion
        function = {"name": "weather", "arguments": '{"city": "Oslo"}'}
        call = {"tool_calls": [{"index": 0, "id": "c", "type": "function", "function": function}]}
        yield make({"content": "a"}), {}
        yield make({"content": "a", "reasoning_content": "b"}), {}
        yield make(call, finish="tool_calls"), {"tools": [WEATHER]}
        yield make({"content": "a"}, finish="length", usage={"completion_tokens": 64}), {}
        yield make({"content": "a"}, finish="length", usage={"completion_tokens": 9}), {}
        yield make({"content": "a"}, matched_stop="END"), {"stop_sequences": ["END"]}
        if stream:
            yield chunks({"content": "a"}, 0.2, {"content": "b"}), {}  # long enough for a ping

    @staticmethod
    def refusing_states() -> Iterator[tuple[str, dict[str, Any]]]:
        """The gate's own state files under which it refuses: a benchmark run."""
        yield "run.json", {"run": "r", "heartbeat": time.time(), "networks": ["10.200.0.0/16"]}

    def take(self, said: Answers, body: dict[str, Any], signed: dict[str, str] = SIGNED) -> None:
        """Sends one request and keeps what came back."""
        status, headers, answer = self.send("POST", "/v1/messages", body, signed)
        said.headers |= set(headers)
        if isinstance(answer, list):
            said.events += answer
        elif status == 200:
            said.messages.append(answer)
        else:
            said.errors.append((status, answer))

    def too_large(self) -> tuple[int, dict[str, Any]]:
        """The answer to a body over the API's limit, which is announced and never sent."""
        head = b"POST /v1/messages HTTP/1.1\r\nHost: x\r\nExpect: 100-continue\r\n"
        head += "".join(f"{name}: {value}\r\n" for name, value in self.signed(KEY).items()).encode()
        with contextlib.closing(self.client()) as client:
            client.connect()
            client.sock.sendall(head + b"Content-Length: 33554433\r\n\r\n")
            with client.sock.makefile("rb") as file:
                answer = file.read()
        return int(answer.split(b" ", 2)[1]), json.loads(answer.partition(b"\r\n\r\n")[2])
