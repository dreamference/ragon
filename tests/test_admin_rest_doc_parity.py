"""Every operation of the v1 OpenAPI description has an entry in the Admin API reference."""

import json
import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
DOCS = ROOT / "docs"


@pytest.mark.xfail(strict=True, reason="bug #5554: bundled OpenAPI omits live operations")
def test_offline_admin_openapi_matches_registry() -> None:
    registry = json.loads((ROOT / "ragon-rs/web/admin-rest.json").read_text(encoding="utf-8"))
    schema = json.loads(
        (DOCS / "reference/admin-rest-v1.openapi.json").read_text(encoding="utf-8")
    )
    live = {(op["method"].lower(), op["path"]) for op in registry}
    bundled = {
        (method, path)
        for path, item in schema["paths"].items()
        for method, operation in item.items()
        if isinstance(operation, dict) and "operationId" in operation
    }
    assert bundled == live, f"Missing: {sorted(live - bundled)}. Extra: {sorted(bundled - live)}."


def test_every_openapi_operation_is_in_the_admin_api_reference():
    spec = json.loads((DOCS / "reference" / "admin-rest-v1.openapi.json").read_text())
    text = "".join(
        (DOCS / "dev" / name).read_text() for name in ("admin-api.md", "admin-api-0.9.11.md")
    )
    listed = set(re.findall(r"^\| `([^`\n]+)` \|", text, re.M))
    paths = set(re.findall(r"^\| `(?:GET|POST|PUT|PATCH|DELETE) (\S+)` \| `([^`]+)`", text, re.M))
    missing = []
    for path, item in spec["paths"].items():
        for method, op in item.items():
            if (
                isinstance(op, dict)
                and "operationId" in op
                and op["operationId"] not in listed | {i for _, i in paths}
            ):
                missing.append(f"{method.upper()} {path} ({op['operationId']})")
    assert not missing, f"no entry in docs/dev/admin-api.md: {missing}"


def test_every_documented_rest_path_is_in_the_openapi_description():
    spec = json.loads((DOCS / "reference" / "admin-rest-v1.openapi.json").read_text())
    text = (DOCS / "dev" / "admin-api.md").read_text()
    for method, path in re.findall(r"^\| `(GET|POST|PUT|PATCH|DELETE) (/\S+)` \|", text, re.M):
        assert method.lower() in spec["paths"].get(path, {}), (
            f"{method} {path} is not in the description"
        )


def test_the_pairing_request_publishes_the_chat_kind():
    """The Account page posts `kind` when pairing a phone, so the description must allow it."""
    spec = json.loads((DOCS / "reference" / "admin-rest-v1.openapi.json").read_text())
    published = spec["paths"]["/account/bindings"]["post"]["requestBody"]
    schema = published["content"]["application/json"]["schema"]
    assert schema["required"] == ["kind"]
    assert schema["properties"]["kind"]["type"] == "string"
    assert schema["properties"]["password"] == {"type": "string", "writeOnly": True}
    assert schema["additionalProperties"] is False
    source = json.loads((DOCS.parent / "ragon-rs" / "web" / "admin-rest.json").read_text())
    operation = next(op for op in source if op["id"] == "newBinding")
    assert operation["requestBody"] == published
