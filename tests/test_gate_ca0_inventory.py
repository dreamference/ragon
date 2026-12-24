"""Check the CA0 target inventory and the sanitized client request fixtures."""

from collections import defaultdict
from collections.abc import Iterator
from csv import DictReader
from hashlib import sha256
from json import loads
from pathlib import Path
from re import fullmatch, sub
from runpy import run_path
from tempfile import TemporaryDirectory
from typing import Final
from unittest import TestCase

FIXTURES: Final = Path(__file__).parent / "fixtures" / "gate_ca0"
TARGETS: Final = {"works", "partly", "not supported"}
CLAUDE_SDK: Final = ("/v1/messages",) * 3 + ("/v1/messages/count_tokens", "/v1/models")
OPENAI_SDK: Final = ("/v1/responses",) * 3 + ("/v1/chat/completions", "/v1/models")
CLAUDE_CLIENTS: Final = {"claude-code", "claude-agent-python", "claude-agent-typescript"}
CLAUDE_API_CLIENTS: Final = {"anthropic-python", "anthropic-typescript"}
OPENAI_API_CLIENTS: Final = {"openai-python", "openai-typescript"}
MESSAGE_ROUTE: Final = "POST /v1/messages"
BETA_MESSAGE_ROUTE: Final = f"{MESSAGE_ROUTE}?beta=true"
BUILDER: Final = Path(__file__).parents[1] / "specs" / "claude-api" / "build_case_inventory.py"
CLAUDE_PAGE: Final = """url: https://platform.claude.com/docs/en/api/beta/messages/create
**POST** `/v1/messages`
## Body parameters
- `fallbacks: optional array of BetaFallbackParam`
  - `output_config: optional BetaOutputConfig or null`
    - `effort: optional "low" or "high"`
      - `"low"`
- `messages: array of BetaBlock`
  - `content: string or array of BetaBlock`
- `output_config: optional BetaOutputConfig`
"""
CLAUDE_VALUE_PAGES: Final = """url: https://platform.claude.com/docs/en/api/sessions/create
**POST** `/v1/sessions`
## Body parameters
- `currency: BetaCurrency`
- `action: NextStep or null`
url: https://platform.claude.com/docs/en/api/sessions
- `BetaCurrency = "USD"`
- `NextStep = "verify" or "wait"`
"""
OPENAI_SPEC: Final = """
paths:
  /responses:
    post:
      responses:
        "429": {$ref: "#/components/responses/Limited"}
        "503":
          headers: {Retry-After: {schema: {type: integer}}}
components:
  responses:
    Limited:
      headers: {Retry-After: {schema: {type: integer}}}
"""


def body_paths(shape: object, prefix: str = "") -> Iterator[str]:
    """Yield the field paths of a recorded body, without entering a tool's own input schema."""
    if isinstance(shape, list):
        for value in shape:
            yield from body_paths(value, prefix)
    elif isinstance(shape, dict) and prefix != "tools.input_schema":
        for name, value in shape.items():
            path = f"{prefix}.{name}" if prefix else name
            yield path
            yield from body_paths(value, path)


class TestCa0Inventory(TestCase):
    """Test that later adapter work can consume the case and observation data."""

    def read_cases(self) -> dict[tuple[str, str, str, str], str]:
        """Resolve grouped rows back to distinct vendor, scope, kind and case keys."""
        with (FIXTURES / "scopes.tsv").open(encoding="utf-8", newline="") as file:
            scopes = {
                row["scope_id"]: (row["vendor"], row["scope"])
                for row in DictReader(file, delimiter="\t")
            }
        self.assertEqual(len(scopes), len(set(scopes.values())))
        cases: dict[tuple[str, str, str, str], str] = {}
        used: set[str] = set()
        with (FIXTURES / "cases.tsv").open(encoding="utf-8", newline="") as file:
            for row in DictReader(file, delimiter="\t"):
                self.assertIn(row["target"], TARGETS)
                for scope_id in row["scope_ids"].split(","):
                    vendor, scope = scopes[scope_id]
                    self.assertEqual(row["vendor"], vendor)
                    key = (vendor, scope, row["kind"], row["case"])
                    self.assertNotIn(key, cases)
                    cases[key] = row["target"]
                    used.add(scope_id)
        self.assertEqual(used, set(scopes))
        return cases

    def test_inventory_indexes_both_references(self) -> None:
        """Find known routes, fields, events and errors of both references."""
        cases = self.read_cases()
        examples = {
            ("claude", MESSAGE_ROUTE, "route", "-"): "partly",
            ("claude", BETA_MESSAGE_ROUTE, "route", "-"): "partly",
            ("claude", BETA_MESSAGE_ROUTE, "body", "output_config.effort.=high"): "partly",
            ("claude", BETA_MESSAGE_ROUTE, "body", "output_config.format.type"): "partly",
            ("claude", BETA_MESSAGE_ROUTE, "body", "output_config.format.schema"): "partly",
            ("claude", MESSAGE_ROUTE, "body", "model"): "partly",
            ("claude", MESSAGE_ROUTE, "body", "cache_control"): "not supported",
            ("claude", MESSAGE_ROUTE, "event", "message_start"): "works",
            ("claude", MESSAGE_ROUTE, "stop-reason", "pause_turn"): "partly",
            ("claude", "content_block_delta", "event-field", "index"): "works",
            ("claude", "HTTP", "error", "529:overloaded_error"): "works",
            ("claude", "GET /v1/files?beta=true", "route", "-"): "not supported",
            ("openai", "POST /v1/chat/completions", "event", "[DONE]"): "works",
            ("openai", "POST /v1/responses", "route", "-"): "partly",
            ("openai", "POST /v1/embeddings", "route", "-"): "partly",
            ("openai", "POST /v1/fine_tuning/jobs", "route", "-"): "not supported",
            ("openai", "HTTP", "error-code", "credit_balance_exhausted"): "not supported",
        }
        self.assertEqual({key: cases.get(key) for key in examples}, examples)
        kinds: dict[str, set[str]] = defaultdict(set)
        for vendor, _, kind, _ in cases:
            kinds[vendor].add(kind)
        self.assertEqual(set(kinds), {"claude", "openai"})
        for vendor_kinds in kinds.values():
            self.assertTrue(
                {"route", "body", "response", "error", "response-header"} <= vendor_kinds
            )

    def test_every_recorded_claude_body_field_has_a_case(self) -> None:
        """Join each field the released clients sent to the cases of the route they called."""
        known: dict[str, set[str]] = defaultdict(set)
        for vendor, scope, kind, case in self.read_cases():
            if (vendor, kind) == ("claude", "body"):
                known[scope].add(sub(r"\.?<[^<>]+>", "", case).removeprefix("."))
        captures = loads((FIXTURES / "requests.json").read_text(encoding="utf-8"))
        checked = 0
        for capture in captures:
            if capture["client"] not in CLAUDE_CLIENTS | CLAUDE_API_CLIENTS:
                continue
            for request in capture["requests"]:
                route = f"{request['method']} {request['path']}"
                if request["query"].get("beta"):
                    route += "?beta=true"
                sent = set(body_paths(request["body"]))
                checked += len(sent)
                with self.subTest(client=capture["client"], route=route):
                    self.assertEqual(sent - known[route], set())
        self.assertGreater(checked, 0)

    def test_responses_retry_header_follows_the_status_reference(self) -> None:
        """Reach Retry-After from the 429 and 503 answers of the Responses route."""
        cases = self.read_cases()
        for status, name in (("429", "RateLimited"), ("503", "ServiceUnavailable")):
            with self.subTest(status=status):
                component = f"responses/Inference{name}"
                reference = f"/response/{status}/{component}"
                self.assertEqual(
                    cases.get(("openai", "POST /v1/responses", "ref", reference)), "partly"
                )
                header = ("openai", component, "response-header", "Retry-After")
                self.assertEqual(cases.get(header), "partly")

    def test_builder_writes_out_types_the_page_only_names(self) -> None:
        """Repeat a type's fields where the page names it again, and stop at recursion."""
        rows = run_path(str(BUILDER))["claude_rows"](CLAUDE_PAGE)
        body = {
            case for _, kind, scope, case in rows if (kind, scope) == ("body", BETA_MESSAGE_ROUTE)
        }
        self.assertLessEqual({"output_config.effort", "output_config.effort.=low"}, body)
        self.assertIn("messages.content", body)
        self.assertNotIn("messages.content.content", body)

    def test_the_table_says_what_the_builder_says(self) -> None:
        """A row on a route the node has is changed in the builder, never by hand in the table."""
        builder = run_path(str(BUILDER))
        kinds = {"header", "query", "path", "body", "response", "error"}
        seen = 0
        for (vendor, scope, kind, case), target in self.read_cases().items():
            if vendor != "claude" or scope.split("?")[0] not in builder["CLAUDE_TARGETS"]:
                continue
            # The builder adds the query's one value beside the page's fields.
            if kind in kinds and (kind, case) != ("query", "beta=true"):
                seen += 1
                self.assertEqual(target, builder["claude_state"](scope, kind, case), case)
        self.assertGreater(seen, 30_000)

    def test_builder_reads_values_a_resource_page_defines(self) -> None:
        """Give a field its values when only another page lists them."""
        rows = run_path(str(BUILDER))["claude_rows"](CLAUDE_VALUE_PAGES)
        body = {case for _, kind, _, case in rows if kind == "body"}
        self.assertEqual(
            body, {"currency", "currency.=USD", "action", "action.=verify", "action.=wait"}
        )

    def test_named_value_types_have_rows_on_their_hosted_routes(self) -> None:
        """Find the values of the three types the operation pages only name."""
        cases = self.read_cases()
        ban = "UserProfileEnforcementActionBan>.action.=verify"
        for scope, kind, case in (
            ("POST /v1/sessions?beta=true", "body", "budget.max_list_cost.currency.=USD"),
            ("GET /v1/user_profiles/{user_profile_id}", "response", f"<{ban}"),
            ("GET /v1/user_profiles/{user_profile_id}?beta=true", "response", f"<Beta{ban}"),
        ):
            with self.subTest(scope=scope):
                self.assertEqual(cases.get(("claude", scope, kind, case)), "not supported")

    def test_sources_name_each_snapshot_and_its_digest(self) -> None:
        """Tell a changed reference from a changed builder."""
        builder = run_path(str(BUILDER))
        with (FIXTURES / "sources.tsv").open(encoding="utf-8", newline="") as file:
            recorded = list(DictReader(file, delimiter="\t"))
        self.assertEqual({row["source"]: row["url"] for row in recorded}, builder["SOURCES"])
        for row in recorded:
            self.assertIsNotNone(fullmatch("[0-9a-f]{64}", row["sha256"]))
        with TemporaryDirectory() as folder:
            for name in builder["SOURCES"]:
                (Path(folder) / name).write_text(name, encoding="utf-8")
            builder["write_sources"](Path(folder), Path(folder))
            with (Path(folder) / "sources.tsv").open(encoding="utf-8", newline="") as file:
                written = {row["source"]: row["sha256"] for row in DictReader(file, delimiter="\t")}
        expected = {name: sha256(name.encode()).hexdigest() for name in builder["SOURCES"]}
        self.assertEqual(written, expected)

    def test_builder_keeps_headers_of_inline_and_referenced_responses(self) -> None:
        """Visit response headers behind a component reference and keep the inline status."""
        rows = run_path(str(BUILDER))["openai_rows"](OPENAI_SPEC)
        headers = {(scope, case) for _, kind, scope, case in rows if kind == "response-header"}
        expected = {
            ("responses/Limited", "Retry-After"),
            ("POST /v1/responses", "Retry-After"),
            ("POST /v1/responses", "/response/503/header/Retry-After"),
        }
        self.assertEqual(headers, expected)

    def test_current_clients_reached_only_the_recorded_routes(self) -> None:
        """Require released SDK variants and both terminal clients in the fixture."""
        captures = loads((FIXTURES / "requests.json").read_text(encoding="utf-8"))
        actual = {entry["client"]: entry for entry in captures}
        expected = (
            dict.fromkeys(CLAUDE_API_CLIENTS, CLAUDE_SDK)
            | dict.fromkeys(OPENAI_API_CLIENTS, OPENAI_SDK)
            | dict.fromkeys(CLAUDE_CLIENTS, ("/v1/messages",))
            | {"codex-cli": ("/v1/responses",)}
        )
        self.assertEqual(set(actual), set(expected))
        self.assertEqual(len(captures), len(expected))
        for client, paths in expected.items():
            with self.subTest(client=client):
                record = actual[client]
                self.assertEqual(record["exit_code"], 0)
                self.assertRegex(record["version"], r"^\d+\.\d+\.\d+$")
                requests = record["requests"]
                self.assertEqual(tuple(request["path"] for request in requests), paths)
                if client in CLAUDE_CLIENTS:
                    self.assertEqual(requests[0]["query"], {"beta": "true"})
                if client in CLAUDE_API_CLIENTS | OPENAI_API_CLIENTS:
                    self.assertIs(requests[1]["body"]["stream"], True)
                    self.assertIn("tools", requests[2]["body"])
                for request in requests:
                    self.assert_client_headers(client, request)

    def test_capture_keeps_shapes_and_public_values(self) -> None:
        """Reject payload values, credential headers with values, and runtime identifiers."""
        captures = loads((FIXTURES / "requests.json").read_text(encoding="utf-8"))
        for request in (request for capture in captures for request in capture["requests"]):
            self.assertTrue(all(fullmatch(r"[a-z0-9-]+", name) for name in request["headers"]))
            for name, value in request["public_header_values"].items():
                with self.subTest(header=name):
                    self.assert_public_header(name, value)
            for name, value in request["query"].items():
                self.assertTrue(value is None or (name, value) == ("beta", "true"))
            self.assert_shape(request["body"])

    def assert_client_headers(self, client: str, request: dict) -> None:
        """Bind credential header names and API version to the observed clients."""
        credential = "x-api-key" if client in CLAUDE_CLIENTS else "authorization"
        self.assertIn(credential, request["headers"])
        if client in CLAUDE_CLIENTS | CLAUDE_API_CLIENTS:
            version = "2023-06-01" if client in CLAUDE_CLIENTS else "2026-10-21"
            self.assertEqual(request["public_header_values"]["anthropic-version"], version)

    def assert_public_header(self, name: str, value: str | list[str]) -> None:
        """Limit preserved header values to protocol constants and date-stamped betas."""
        if name == "anthropic-version":
            self.assertIn(value, ("2023-06-01", "2026-10-21"))
        elif name == "anthropic-beta":
            self.assertIsInstance(value, list)
            self.assertTrue(all(fullmatch(r"[a-z0-9-]+-\d{4}-\d{2}-\d{2}", v) for v in value))
        else:
            self.assertIn(name, {"accept", "content-type"})
            self.assertIn(value, ("application/json", "text/event-stream", "*/*"))

    def assert_shape(self, shape: object) -> None:
        """Check structure recursively while values remain type placeholders."""
        if isinstance(shape, dict):
            for value in shape.values():
                self.assert_shape(value)
        elif isinstance(shape, list):
            for value in shape:
                self.assert_shape(value)
        elif shape is not None and not isinstance(shape, bool):
            self.assertIn(shape, ("str", "int", "float"))
