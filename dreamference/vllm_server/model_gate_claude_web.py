"""Web search and web fetch as the Messages API's server tools (RAGON_CLAUDE_API §5.4, CL-45).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
with `model_gate_claude.py`. The model is offered the two tools as plain functions; when it calls
one, the route has the node's web service run it (`dreamference/node/gate_web_service.py`, over a
Unix socket) and goes on with the result. This module holds the rules of that turn: the tool types,
the domain lists, how often a tool may run, which addresses may be fetched, and the blocks.
"""

import asyncio
import base64
import binascii
import datetime
import html
import json
import re
import secrets
import urllib.parse
from collections import Counter
from collections.abc import Iterable, Iterator
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Final

SEARCH: Final[str] = "web_search"
FETCH: Final[str] = "web_fetch"
# Every dated version of the two types. The later ones differ only for code execution, which the
# node does not have (CL-46).
TYPES: Final[dict[str, str]] = {
    "web_search_20250305": SEARCH,
    "web_search_20260209": SEARCH,
    "web_search_20260318": SEARCH,
    "web_fetch_20250910": FETCH,
    "web_fetch_20260209": FETCH,
    "web_fetch_20260309": FETCH,
    "web_fetch_20260318": FETCH,
}
SERVER_USE: Final[str] = "server_tool_use"
RESULT_TYPES: Final[dict[str, str]] = {
    "web_search_tool_result": SEARCH,
    "web_fetch_tool_result": FETCH,
}
TOOL_USE: Final[str] = "tool_use"
TOOL_RESULT: Final[str] = "tool_result"
FETCHED: Final[str] = "web_fetch_result"
USER: Final[str] = "user"
ASSISTANT: Final[str] = "assistant"
TEXT: Final[str] = "text"
CONTENT: Final[str] = "content"

# The engine's answers one request may take; a turn that still searches then ends in `pause_turn`.
ROUNDS: Final[int] = 10
RESULTS: Final[int] = 10
# Asked of the search service when a domain list will leave some out.
RESULTS_TO_FILTER: Final[int] = 50
# Sites named in the query itself, so that the engines look there; more would crowd the query.
SITES: Final[int] = 5
QUERY_LIMIT: Final[int] = 1000
URL_LIMIT: Final[int] = 250
# A page's characters for the model: the default of the node's own fetch tool, and its most.
PAGE_CHARS: Final[int] = 20_000
MOST_PAGE_CHARS: Final[int] = 100_000
CHARS_A_TOKEN: Final[int] = 4
CUT_PAGE: Final[str] = "\n\n[The page goes on after this point.]"

SOCKET: Final[tuple[str, str]] = ("runtime", "web.sock")
# More than the service's own wait and run together, so that it is the one to answer.
SERVICE_TIMEOUT_S: Final[float] = 190.0
# One request's calls in the service at a time: it serves the others beside it.
AT_ONCE: Final[int] = 4
ANSWER_LIMIT: Final[int] = 4 << 20

UNAVAILABLE: Final[str] = "unavailable"
INVALID: Final[str] = "invalid_tool_input"
USED_UP: Final[str] = "max_uses_exceeded"
NOT_ALLOWED: Final[str] = "url_not_allowed"
SENTENCES: Final[dict[str, str]] = {
    INVALID: "The tool's input is not valid.",
    USED_UP: "The tool may not be used again in this turn. Answer with what is known.",
    NOT_ALLOWED: "The request does not allow this address.",
    "query_too_long": f"A query may have at most {QUERY_LIMIT} characters.",
    "url_too_long": f"An address may have at most {URL_LIMIT} characters.",
    "url_not_in_prior_context": (
        "Only an address that the user, a search or an earlier result gave can be fetched."
    ),
    UNAVAILABLE: "The node's web service did not answer.",
}
# The API has a snippet encrypted; the node's is only packed, and read back when a client returns it.
PACKED: Final[str] = "ragon1."

DOMAIN: Final[re.Pattern[str]] = re.compile(
    r"([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*)"
    r"(/[^\s?#]*)?",
    re.IGNORECASE,
)
URL: Final[re.Pattern[str]] = re.compile(
    r"https?://[^\s<>\"'`\\|{}^\u201c\u201d\u2018\u2019\u00ab\u00bb\u201e]+", re.IGNORECASE
)
# An address written without its scheme, which only a person's own text is searched for.
BARE_URL: Final[re.Pattern[str]] = re.compile(
    r"(?<![\w@/.:-])(?:[a-z0-9][a-z0-9-]{0,62}\.){1,8}[a-z]{2,24}(?![\w-])(?::\d{1,5})?"
    r"(?:/[^\s<>\"'`\\|{}^\u201c\u201d\u2018\u2019\u00ab\u00bb\u201e]*)?",
    re.IGNORECASE,
)
URL_ENDS: Final[str] = ".,;:!?)]*_~"
DEFAULT_PORTS: Final[dict[str, int]] = {"http": 80, "https": 443}
# What of a source `url_sources` lets count.
ALL: Final[str] = "all"
NONE: Final[str] = "none"
ONLY: Final[str] = "only"
EXCEPT: Final[str] = "except"
SOURCES: Final[tuple[str, ...]] = ("user_input", "client_tool_results", "server_tool_results")

SEARCH_TEXT: Final[str] = (
    "Search the web. Returns the address, title and an excerpt of each result. Use it for what "
    "may have changed or what you are not sure of, and name the addresses the answer rests on."
)
FETCH_TEXT: Final[str] = (
    "Read a web page as text. `url` must be a whole address that the user gave or that appears in "
    "an earlier result."
)


class WebRefusalError(ValueError):
    """A request the API refuses because of its server tools."""


@dataclass
class WebTool:
    """One server tool as the request declares it."""

    name: str
    max_uses: int | None = None
    allowed: tuple[str, ...] = ()
    blocked: tuple[str, ...] = ()
    page_chars: int = PAGE_CHARS
    sources: dict[str, dict[str, Any]] = field(default_factory=dict)


class ModelGateClaudeWeb:
    """The server tools of one request and what its turn has used of them."""

    def __init__(self, tools: dict[str, WebTool], messages: list[Any]) -> None:
        """Set up the turn; `read` does it from a request.

        Args:
            tools: The declared tools by name.
            messages: The request's messages, each result beside its call.
        """
        self.tools = tools
        self.messages = messages
        self.used: Counter[str] = Counter()  # calls of this turn, failed ones too
        self.done: Counter[str] = Counter()  # calls of this request that got an answer
        self.pending: list[dict[str, Any]] = []  # calls an earlier answer left to this one
        self.found: dict[str, set[str]] = {SEARCH: set(), FETCH: set()}  # by this request's calls
        self.given: set[str] | None = None  # the addresses the conversation gave
        self.usage: dict[str, Any] = {}

    # -- the request ---------------------------------------------------------------------------

    @classmethod
    def name(cls, kind: object) -> str | None:
        """The name a tool of this type has; None for a type that is neither."""
        return TYPES.get(kind) if isinstance(kind, str) else None

    @classmethod
    def definition(cls, tool: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        """The description and the input schema the model gets for a tool `name` knows."""
        if TYPES[tool["type"]] == FETCH:
            text, wanted, about = FETCH_TEXT, "url", "The address to read."
        else:
            text, wanted, about = SEARCH_TEXT, "query", "The search terms."
            place = tool.get("user_location")
            if isinstance(place, dict):
                parts = [place.get(name) for name in ("city", "region", "country", "timezone")]
                near = ", ".join(part for part in parts if isinstance(part, str) and part)
                text += f" The user is near {near}." if near else ""
        schema = {
            "type": "object",
            "properties": {wanted: {"type": "string", "description": about}},
            "required": [wanted],
            "additionalProperties": False,
        }
        return text, schema

    @classmethod
    def without_effect(cls, tool: dict[str, Any]) -> list[str]:
        """The names of a tool's fields the node ignores."""
        cited = tool.get("citations")
        names = ["citations"] if isinstance(cited, dict) and cited.get("enabled") else []
        # Only for calls made by code execution.
        return names + (["response_inclusion"] if tool.get("response_inclusion") else [])

    @classmethod
    def read(cls, record: dict[str, Any]) -> "ModelGateClaudeWeb":
        """The server tools of a request, and its conversation put in order for `to_chat`.

        A result moves next to its call: an answer whose call ran later, because the client had a
        tool of its own to run first, has its result in the message after. What is malformed in
        another way is left for `to_chat` to refuse.

        Args:
            record: The request; its `messages` are replaced, not changed.

        Returns:
            ModelGateClaudeWeb: The turn, its `pending` calls still to run.

        Raises:
            WebRefusalError: For a tool or a conversation the API refuses.
        """
        cls.check_blocks(record.get("messages"))
        listed = record.get("tools")
        tools = cls.declared(listed if isinstance(listed, list) else [])
        messages = record.get("messages")
        if not isinstance(messages, list):
            return cls(tools, [])
        turn = cls(tools, cls.settled(messages))
        record["messages"] = turn.messages
        turn.take_stock()
        return turn

    @classmethod
    def declared(cls, listed: list[Any]) -> dict[str, WebTool]:
        """The server tools among a request's tools."""
        kinds: dict[str, set[str]] = {"client": set(), "server": set()}
        for tool in listed:
            if isinstance(tool, dict) and isinstance(tool.get("name"), str):
                kinds["server" if cls.name(tool.get("type")) else "client"].add(tool["name"])
        out: dict[str, WebTool] = {}
        for index, tool in enumerate(listed):
            name = cls.name(tool.get("type")) if isinstance(tool, dict) else None
            if name is None:
                continue
            where = f"tools.{index}.{tool['type']}"
            if tool.get("name") != name:
                raise WebRefusalError(f"{where}.name: Input should be '{name}'")
            allowed, blocked = (
                cls.domains(tool.get(key), f"{where}.{key}")
                for key in ("allowed_domains", "blocked_domains")
            )
            if allowed and blocked:
                raise WebRefusalError(
                    f"{where}: only one of allowed_domains and blocked_domains can be given"
                )
            out[name] = WebTool(
                name,
                cls.whole(tool.get("max_uses"), f"{where}.max_uses"),
                allowed,
                blocked,
                cls.page_chars(tool, where),
                cls.sources(tool, where, kinds) if name == FETCH else {},
            )
        return out

    @classmethod
    def whole(cls, value: object, where: str) -> int | None:
        """An optional number of at least one."""
        if value is None:
            return None
        if type(value) is not int or value < 1:
            raise WebRefusalError(f"{where}: Input should be an integer greater than 0")
        return value

    @classmethod
    def page_chars(cls, tool: dict[str, Any], where: str) -> int:
        """How much of a page the model gets; `max_content_tokens` is a rough limit in the API too."""
        tokens = cls.whole(tool.get("max_content_tokens"), f"{where}.max_content_tokens")
        return PAGE_CHARS if tokens is None else min(tokens * CHARS_A_TOKEN, MOST_PAGE_CHARS)

    @classmethod
    def domains(cls, value: object, where: str) -> tuple[str, ...]:
        """A domain list, each entry a host with an optional path and no scheme."""
        if value is None:
            return ()
        if not isinstance(value, list) or not all(isinstance(entry, str) for entry in value):
            raise WebRefusalError(f"{where}: Input should be a list of domains")
        for index, entry in enumerate(value):
            if DOMAIN.fullmatch(entry) is None:
                raise WebRefusalError(
                    f"{where}.{index}: expected a domain without a scheme, such as example.com; "
                    "a wildcard may stand in the path only"
                )
        return tuple(value)

    @classmethod
    def sources(
        cls, tool: dict[str, Any], where: str, kinds: dict[str, set[str]]
    ) -> dict[str, dict[str, Any]]:
        """The `url_sources` of a fetch tool, checked."""
        given = tool.get("url_sources")
        if given is None:
            return {}
        where += ".url_sources"
        if not isinstance(given, dict) or not set(given) <= set(SOURCES):
            raise WebRefusalError(f"{where}: expected {', '.join(SOURCES)}")
        for key, rule in given.items():
            kind = rule.get("type") if isinstance(rule, dict) else None
            filters = () if key == SOURCES[0] else (ONLY, EXCEPT)
            if kind not in (ALL, NONE, *filters):
                raise WebRefusalError(f"{where}.{key}.type: not a known choice")
            if kind not in filters:
                continue
            known = [*kinds["client" if key == SOURCES[1] else "server"]]
            named = rule.get("tools")
            for one in named if isinstance(named, list) else [None]:
                if not isinstance(one, dict) or one.get("name") not in known:
                    raise WebRefusalError(
                        f"{where}.{key}.tools: each must name a tool of the request"
                    )
        return given

    # -- the conversation ----------------------------------------------------------------------

    @classmethod
    def check_blocks(cls, messages: object) -> None:
        """Refuses a block whose type, name or ids are no text, before anything is looked up by one.

        Raises:
            WebRefusalError: For such a block.
        """
        for index, message in enumerate(messages if isinstance(messages, list) else []):
            content = message.get("content") if isinstance(message, dict) else None
            for place, block in enumerate(content if isinstance(content, list) else []):
                if isinstance(block, dict) and (wrong := cls.misshapen(block)):
                    raise WebRefusalError(f"messages.{index}.content.{place}.{wrong}")

    @classmethod
    def misshapen(cls, block: dict[str, Any]) -> str:
        """The first field of a block that is not of its type, with what it should be; or ""."""
        kind = block.get("type")
        texts = ["type"]
        if kind == SERVER_USE:
            texts += ["id", "name"]
        elif isinstance(kind, str) and kind in RESULT_TYPES:
            texts.append("tool_use_id")
        for name in texts:
            if not isinstance(block.get(name, ""), str):  # One that is missing is no key.
                return f"{name}: Input should be a valid string"
        if kind == SERVER_USE and not isinstance(block.get("input", {}), dict):
            return "input: Input should be an object"
        return ""

    @classmethod
    def blocks(cls, message: object, role: str) -> list[dict[str, Any]]:
        """The blocks of a message of this role, plain text as one; none for another role."""
        if not isinstance(message, dict) or message.get("role") != role:
            return []
        content = message.get("content")
        if isinstance(content, str):
            return [{"type": TEXT, "text": content}]
        return [b for b in content if isinstance(b, dict)] if isinstance(content, list) else []

    @classmethod
    def is_call(cls, block: dict[str, Any]) -> bool:
        """Whether a block is a call of one of the two tools."""
        return block.get("type") == SERVER_USE and block.get("name") in RESULT_TYPES.values()

    @classmethod
    def settled(cls, messages: list[Any]) -> list[Any]:
        """The messages, each result in the message of its call; one left empty is dropped."""
        made: dict[str, int] = {}
        out: list[Any] = list(messages)
        for index, message in enumerate(messages):
            for block in cls.blocks(message, ASSISTANT):
                if cls.is_call(block) and isinstance(block.get("id"), str):
                    made[block["id"]] = index
                if block.get("type") not in RESULT_TYPES:
                    continue
                call = block.get("tool_use_id")
                home = made.get(call) if isinstance(call, str) else None
                if home is None:
                    raise WebRefusalError(
                        f"messages.{index}: unexpected `tool_use_id` found in "
                        f"`{block['type']}` blocks: {call}"
                    )
                if home != index:
                    rest = [one for one in out[index]["content"] if one is not block]
                    out[index] = {**out[index], "content": rest}
                    out[home] = {**out[home], "content": [*out[home]["content"], block]}
        return [
            message
            for message, given in zip(out, messages, strict=True)
            if message is given or message["content"]
        ]

    def take_stock(self) -> None:
        """Counts what the turn has used, and finds the calls that are still to run.

        A turn begins with the last user message that is more than tool results.
        """
        start = 0
        for index, message in enumerate(self.messages):
            if isinstance(message, dict) and message.get("role") == USER:
                blocks = self.blocks(message, USER)
                if any(block.get("type") != TOOL_RESULT for block in blocks):
                    start = index
        for index, message in enumerate(self.messages):
            blocks = self.blocks(message, ASSISTANT)
            answered = {b.get("tool_use_id") for b in blocks if b.get("type") in RESULT_TYPES}
            for block in filter(self.is_call, blocks):
                name, call = block["name"], block.get("id")
                if call in answered:
                    self.used[name] += index > start
                    continue
                said = f"messages.{index}: `{name}` tool use with id `{call}` was found "
                if index < start:
                    raise WebRefusalError(
                        f"{said}without a corresponding `{name}_tool_result` block"
                    )
                if name not in self.tools:
                    raise WebRefusalError(f"{said}but no `{name}` tool was provided")
                self.pending.append(block)

    def place(self, results: list[dict[str, Any]]) -> list[Any]:
        """The messages with the results of the `pending` calls beside them."""
        by_call = {block["tool_use_id"]: block for block in results}
        out = []
        for message in self.messages:
            calls = [b.get("id") for b in self.blocks(message, ASSISTANT) if self.is_call(b)]
            here = [by_call[call] for call in calls if call in by_call]
            out.append({**message, "content": [*message["content"], *here]} if here else message)
        self.messages = out
        return out

    # -- a call --------------------------------------------------------------------------------

    def request(self, use: dict[str, Any]) -> tuple[dict[str, Any] | None, str]:
        """What to ask the node's web service for a call, or the error code of one not to run.

        Args:
            use: The call's `server_tool_use` block. It counts as used either way.
        """
        tool = self.tools[use["name"]]
        self.used[tool.name] += 1
        if tool.max_uses is not None and self.used[tool.name] > tool.max_uses:
            return None, USED_UP
        given = use.get("input")
        given = given if isinstance(given, dict) else {}
        wanted = given.get("url" if tool.name == FETCH else "query")
        if not isinstance(wanted, str) or not wanted.strip():
            return None, INVALID
        code = self.barred(tool, wanted)
        if code:
            return None, code
        if tool.name == FETCH:
            return {
                "tool": FETCH,
                "url": wanted.strip(),
                "max_chars": tool.page_chars,
                "allowed": tool.allowed,
                "blocked": tool.blocked,
            }, ""
        return {
            "tool": SEARCH,
            "query": self.query(wanted, tool.allowed),
            "max_results": RESULTS_TO_FILTER if tool.allowed or tool.blocked else RESULTS,
        }, ""

    def barred(self, tool: WebTool, wanted: str) -> str:
        """The error code of a query or an address that is not to be sent; empty for one that is."""
        if tool.name == SEARCH:
            return "query_too_long" if len(wanted) > QUERY_LIMIT else ""
        if len(wanted) > URL_LIMIT:
            return "url_too_long"
        address = self.normal(wanted)
        if address is None:
            return INVALID
        if not self.permits(tool, wanted):
            return NOT_ALLOWED
        return "" if address in self.known(tool) else "url_not_in_prior_context"

    @classmethod
    def query(cls, query: str, allowed: tuple[str, ...]) -> str:
        """The query, the few sites it is limited to named in it."""
        sites = sorted({f"site:{entry.partition('/')[0]}" for entry in allowed})
        if not sites or len(sites) > SITES:
            return query
        return f"{query} {sites[0] if len(sites) == 1 else '(' + ' OR '.join(sites) + ')'}"

    @classmethod
    def permits(cls, tool: WebTool, url: str) -> bool:
        """Whether the domain lists of a tool let an address through."""
        if tool.allowed:
            return any(cls.covers(entry, url, tool.name) for entry in tool.allowed)
        return not any(cls.covers(entry, url, tool.name) for entry in tool.blocked)

    @classmethod
    def covers(cls, entry: str, url: str, name: str) -> bool:
        """Whether a domain entry covers an address: the host, its subdomains, a path under its own.

        As in the API, an entry with a path never covers an address to fetch.
        """
        domain, _, path = entry.lower().partition("/")
        try:
            parts = urllib.parse.urlsplit(url.strip())
            host = (parts.hostname or "").rstrip(".")
        except ValueError:
            return False
        if host != domain and not host.endswith(f".{domain}"):
            return False
        return not path or (name == SEARCH and cls.under(f"/{path}", parts.path.lower() or "/"))

    @classmethod
    def under(cls, pattern: str, path: str) -> bool:
        """Whether a path is the pattern's or below it; `*` stands for any characters."""

        def whole(end: int) -> bool:
            return pattern.endswith("/") or path[end : end + 1] in ("", "/")

        first, *rest = pattern.split("*")
        if not path.startswith(first):
            return False
        at = len(first)
        if not rest:
            return whole(at)
        for part in rest[:-1]:
            at = path.find(part, at)
            if at < 0:
                return False
            at += len(part)
        if not rest[-1]:
            return True
        while (at := path.find(rest[-1], at)) >= 0:
            if whole(at + len(rest[-1])):
                return True
            at += 1
        return False

    # -- which addresses may be fetched --------------------------------------------------------

    @classmethod
    def normal(cls, url: str) -> str | None:
        """An address in the one form addresses are compared in; None when it is not a web one."""
        try:
            parts = urllib.parse.urlsplit(url.strip())
            host, port = (parts.hostname or "").rstrip("."), parts.port
        except ValueError:
            return None
        scheme = parts.scheme.lower()
        if scheme not in DEFAULT_PORTS or not host:
            return None
        who = "".join(parts.netloc.rpartition("@")[:2])
        where = "" if port in (None, DEFAULT_PORTS[scheme]) else f":{port}"
        rest = urllib.parse.quote(parts.path or "/", safe="/%:@!$&'()*+,;=~")
        query = (
            f"?{urllib.parse.quote(parts.query, safe='/%:@!$&()*+,;=~?')}" if parts.query else ""
        )
        return f"{scheme}://{who}{host}{where}{rest}{query}"

    @classmethod
    def addresses(cls, text: str, bare: bool = False) -> Iterator[str]:
        """The addresses written in a text, in their normal form.

        Args:
            text: The text.
            bare: Also those written without `https://`.
        """
        written = [match[0] for match in URL.finditer(text)]
        if bare:
            for match in BARE_URL.finditer(text):
                written += [f"https://{match[0]}", f"http://{match[0]}"]
        for url in written:
            forms = {url, url.rstrip(URL_ENDS), html.unescape(url)}
            # The end of a Markdown link, or of a sentence in brackets.
            forms |= {url.partition(end)[0] for start, end in ("()", "[]") if start not in url}
            for form in forms:
                if (address := cls.normal(form)) is not None:
                    yield address

    def known(self, tool: WebTool) -> set[str]:
        """The addresses the conversation gave, from the sources the tool admits."""
        if self.given is None:
            self.given = set()
            for source, name, text in self.sayings():
                if self.admits(tool, source, name):
                    self.given.update(self.addresses(text, bare=source == SOURCES[0]))
        found = [self.found[name] for name in self.found if self.admits(tool, SOURCES[2], name)]
        return self.given.union(*found)

    def sayings(self) -> Iterator[tuple[str, str | None, str]]:
        """Each text of the conversation that can give an address: its source, tool and words."""
        names: dict[object, str] = {}
        for message in self.messages:
            for block in self.blocks(message, ASSISTANT):
                if block.get("type") == TOOL_USE:
                    names[str(block.get("id"))] = str(block.get("name"))
                elif (server := RESULT_TYPES.get(str(block.get("type")))) is not None:
                    yield SOURCES[2], server, self.text(block)
            for block in self.blocks(message, USER):
                of_tool = block.get("type") == TOOL_RESULT
                name = names.get(str(block.get("tool_use_id"))) if of_tool else None
                for text in self.texts(block):
                    yield SOURCES[int(of_tool)], name, text

    @classmethod
    def admits(cls, tool: WebTool, source: str, name: str | None = None) -> bool:
        """Whether `url_sources` lets a source, or the results of one of its tools, count."""
        rule = tool.sources.get(source) or {"type": ALL}
        if rule["type"] in (ALL, NONE):
            return bool(rule["type"] == ALL)
        named = name in [one["name"] for one in rule["tools"]]
        return named == (rule["type"] == ONLY)

    @classmethod
    def texts(cls, block: dict[str, Any]) -> Iterator[str]:
        """Every text a person or a client's tool put in a block."""
        waiting: list[Any] = [block]
        while waiting:
            item = waiting.pop()
            if isinstance(item, list):
                waiting += item
            elif isinstance(item, str):
                yield item
            elif isinstance(item, dict):
                keys = ["text", "title", "context", "content", "url"]
                # `data` is a text source's text; another source's is no text.
                keys += ["data"] if item.get("type") == TEXT else []
                waiting += [item.get(key) for key in (*keys, "source") if item.get(key)]

    # -- the blocks ----------------------------------------------------------------------------

    @classmethod
    def call_id(cls) -> str:
        """The id of a new `server_tool_use` block."""
        return f"srvtoolu_{secrets.token_hex(12)}"

    def mark(self, content: list[dict[str, Any]]) -> list[dict[str, Any]]:
        """The blocks of an answer, a call of a server tool as the API's block for one."""
        return [
            {**block, "type": SERVER_USE, "id": self.call_id(), "caller": {"type": "direct"}}
            if block["type"] == TOOL_USE and block["name"] in self.tools
            else block
            for block in content
        ]

    @classmethod
    def error(cls, use: dict[str, Any], code: str, message: str = "") -> dict[str, Any]:
        """The result block of a call that failed; `message` is the node's own addition."""
        kind = f"{use['name']}_tool_result"
        content = {
            "type": f"{kind}_error",
            "error_code": code,
            "message": message or SENTENCES.get(code, code),
        }
        return cls.block(use, content)

    @classmethod
    def block(cls, use: dict[str, Any], content: object) -> dict[str, Any]:
        """The result block of a call."""
        return {
            "type": f"{use['name']}_tool_result",
            "tool_use_id": use["id"],
            "content": content,
            "caller": {"type": "direct"},
        }

    def result(self, use: dict[str, Any], told: dict[str, Any]) -> dict[str, Any]:
        """The result block for what the node's web service answered."""
        if told.get("error_code"):
            return self.error(use, str(told["error_code"]), str(told.get("message") or ""))
        tool = self.tools[use["name"]]
        if tool.name == SEARCH:
            rows = told.get("results")
            found = [
                {
                    "type": "web_search_result",
                    "url": row["url"],
                    "title": str(row.get("title") or row["url"]),
                    "encrypted_content": self.pack(str(row.get("snippet") or "")),
                    "page_age": str(row["published"]) if row.get("published") else None,
                }
                for row in (rows if isinstance(rows, list) else [])
                if isinstance(row, dict)
                and isinstance(row.get("url"), str)
                and self.normal(row["url"]) is not None
                and self.permits(tool, row["url"])
            ]
            out = self.block(use, found[:RESULTS])
        else:
            page = told.get("final_url")
            if not isinstance(page, str) or not isinstance(told.get("text"), str):
                return self.error(use, UNAVAILABLE)
            if not self.permits(tool, page):  # Where a redirect led.
                return self.error(use, NOT_ALLOWED)
            now = datetime.datetime.now(datetime.UTC)
            text = told["text"] + (CUT_PAGE if told.get("truncated") else "")
            source = {"type": TEXT, "media_type": "text/plain", "data": text}
            document = {
                "type": "document",
                "source": source,
                "title": told.get("title") or None,
                "citations": None,
            }
            content = {
                "type": FETCHED,
                "url": page,
                "content": document,
                "retrieved_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
            }
            out = self.block(use, content)
        self.done[tool.name] += 1
        self.found[tool.name].update(self.addresses(self.text(out)))
        return out

    @classmethod
    def pack(cls, text: str) -> str:
        """An excerpt as the opaque string the API's block has for it."""
        return PACKED + base64.b64encode(text.encode("utf-8", "replace")).decode("ascii")

    @classmethod
    def unpack(cls, text: object) -> str:
        """The excerpt in such a string; empty for one the node did not make."""
        if not isinstance(text, str) or not text.startswith(PACKED):
            return ""
        try:
            data = base64.b64decode(text[len(PACKED) :], validate=True)
        except (ValueError, binascii.Error):
            return ""
        return data.decode("utf-8", "replace")

    @classmethod
    def text(cls, block: dict[str, Any]) -> str:
        """What the model reads of a result block, the same now and when a client returns it."""
        content = block.get("content")
        if isinstance(content, list):
            rows = [
                f"<search_result>\n<source>{row.get('url')}</source>\n<title>{row.get('title')}"
                f"</title>\n{cls.dated(row)}{cls.unpack(row.get('encrypted_content'))}\n"
                "</search_result>"
                for row in content
                if isinstance(row, dict)
            ]
            return "\n\n".join(rows) or "The search found nothing."
        content = content if isinstance(content, dict) else {}
        if content.get("type") != FETCHED:
            code = str(content.get("error_code") or UNAVAILABLE)
            said = content.get("message")
            return f"Error: {said if isinstance(said, str) else SENTENCES.get(code, code)}"
        document = content.get("content")
        document = document if isinstance(document, dict) else {}
        data = cls.page(document)
        if data is None:
            data = "[This document could not be read on this node.]"
        title = document.get("title")
        heading = f"<title>{title}</title>\n" if isinstance(title, str) and title else ""
        return f"<document>\n<source>{content.get('url')}</source>\n{heading}{data}\n</document>"

    @classmethod
    def page(cls, document: dict[str, Any]) -> str | None:
        """A fetched document's text; None for a PDF or a picture, which another server fetched."""
        source = document.get("source")
        source = source if isinstance(source, dict) else {}
        if source.get("type") == TEXT:
            data = source.get("data")
            return data if isinstance(data, str) else None
        if source.get("type") != CONTENT:
            return None
        inner = source.get("content")
        if isinstance(inner, str):
            return inner
        texts = [
            block["text"]
            for block in (inner if isinstance(inner, list) else [])
            if cls.is_text(block)
        ]
        return "\n\n".join(texts) if texts else None

    @classmethod
    def is_text(cls, block: object) -> bool:
        """Whether a block of a document is text that the model can be given."""
        return (
            isinstance(block, dict)
            and block.get("type") == TEXT
            and isinstance(block.get("text"), str)
        )

    @classmethod
    def unread(cls, block: dict[str, Any]) -> bool:
        """Whether a result block holds a document, or a part of one, that `text` leaves out."""
        content = block.get("content")
        if not isinstance(content, dict) or content.get("type") != FETCHED:
            return False
        document = content.get("content")
        document = document if isinstance(document, dict) else {}
        if cls.page(document) is None:
            return True
        inner = document["source"].get("content")
        return isinstance(inner, list) and not all(map(cls.is_text, inner))

    @classmethod
    def dated(cls, row: dict[str, Any]) -> str:
        """The line with a result's age, when the search said it."""
        age = row.get("page_age")
        return f"<page_age>{age}</page_age>\n" if isinstance(age, str) and age else ""

    # -- the turn ------------------------------------------------------------------------------

    def count(self, usage: object) -> None:
        """Adds one engine answer's usage to the turn's."""
        self.usage = self.added(self.usage, usage if isinstance(usage, dict) else {})

    @classmethod
    def added(cls, total: dict[str, Any], more: dict[str, Any]) -> dict[str, Any]:
        """Two usage records in one, number by number."""
        out = dict(total)
        for name, value in more.items():
            if isinstance(value, dict):
                held = out.get(name)
                out[name] = cls.added(held if isinstance(held, dict) else {}, value)
            elif type(value) is int:
                held = out.get(name)
                out[name] = value + (held if type(held) is int else 0)
        return out

    def requests(self) -> dict[str, int] | None:
        """The usage's `server_tool_use`; None when nothing was searched or fetched."""
        if not self.done:
            return None
        return {f"{name}_requests": self.done[name] for name in (FETCH, SEARCH)}

    @classmethod
    async def ask(cls, state_dir: str, asked: dict[str, Any]) -> dict[str, Any]:
        """The node's web service's answer to one request; an error record when it gives none."""
        path = str(Path(state_dir).joinpath(*SOCKET))
        writer = None
        try:
            async with asyncio.timeout(SERVICE_TIMEOUT_S):
                reader, writer = await asyncio.open_unix_connection(path, limit=ANSWER_LIMIT)
                writer.write(json.dumps(asked).encode("utf-8") + b"\n")
                await writer.drain()
                told = json.loads(await reader.readline())
        except (OSError, ValueError, AttributeError):  # `AttributeError`: a system without them.
            told = None
        finally:
            if writer is not None:
                writer.close()
        return told if isinstance(told, dict) else {"error_code": UNAVAILABLE}

    async def run(self, state_dir: str, uses: Iterable[dict[str, Any]]) -> list[dict[str, Any]]:
        """The result blocks of some calls, in their order; those that may run do so together."""
        asked = [(use, *self.request(use)) for use in uses]
        turn = asyncio.Semaphore(AT_ONCE)

        async def ask(wanted: dict[str, Any]) -> dict[str, Any]:
            async with turn:
                return await self.ask(state_dir, wanted)

        told = await asyncio.gather(*(ask(wanted) for _, wanted, _ in asked if wanted is not None))
        answers = iter(told)
        return [
            self.error(use, code) if wanted is None else self.result(use, next(answers))
            for use, wanted, code in asked
        ]
