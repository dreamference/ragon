"""Check the CA0 target inventory and the sanitized client request fixtures."""

from collections import defaultdict
from csv import DictReader
from json import loads
from pathlib import Path
from re import fullmatch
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


class TestCa0Inventory(TestCase):
    """Test that later adapter work can consume the case and observation data."""

    def test_inventory_indexes_both_references(self) -> None:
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
        examples = {
            ("claude", MESSAGE_ROUTE, "route", "-"): "partly",
            ("claude", f"{MESSAGE_ROUTE}?beta=true", "route", "-"): "partly",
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
