"""Extract case identifiers from the two public API references."""

import hashlib
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

import yaml

WORKS = "works"
PARTLY = "partly"
UNSUPPORTED = "not supported"
ALLOWED = {WORKS, PARTLY, UNSUPPORTED}
CLAUDE_API = "https://platform.claude.com/docs/en/api/"
CLAUDE_DOCS = "https://platform.claude.com/docs/en/"
OPENAI_DOCS = "https://developers.openai.com/api/docs/guides/"
OPENAI_COMMIT = "bcebb19ea6f419e0aa129b54b0ee1079017536e7"
SOURCES = {
    "claude-errors.md": CLAUDE_DOCS + "api/errors.md",
    "claude-full.txt": "https://platform.claude.com/llms-full.txt",
    "claude-limits.md": CLAUDE_DOCS + "api/rate-limits.md",
    "claude-shared.md": CLAUDE_DOCS + "api/$shared.md",
    "claude-stream.md": CLAUDE_DOCS + "build-with-claude/streaming.md",
    "openai-errors.md": OPENAI_DOCS + "error-codes.md",
    "openai-limits.md": OPENAI_DOCS + "rate-limits.md",
    "openai.yaml": f"https://raw.githubusercontent.com/openai/openai-openapi/{OPENAI_COMMIT}/openapi.yaml",
}
CLAUDE_ROUTE = re.compile(r"^\*\*(GET|POST|DELETE|PATCH|PUT|HEAD|OPTIONS)\*\* `(/[^ `]+)`$")
BULLET = re.compile(r"^( *)[-*] `([^\x60]+)`(?: \(HTTP status (\d{3})\))?\s*$")
NAME = re.compile(r'^"?([\w.$@/-]+)"?:\s+(.+)$')
ALIAS = re.compile(r'^ *- `([A-Z]\w+) = ("[^"]+"(?: or "[^"]+")*)`\s*$')
OBJECT = re.compile(r"^([\w.]+) object$")
TYPE = re.compile(r"\b[A-Z][A-Za-z0-9]+\b")
HEADING = re.compile(r"^#+ (.+)$")
BETA = re.compile(r"\b[a-z][a-z0-9-]+-20\d\d-\d\d-\d\d\b")
HTTP_METHODS = {"get", "put", "post", "delete", "options", "head", "patch", "trace"}

CLAUDE_TARGETS = {
    "POST /v1/messages",
    "POST /v1/messages/count_tokens",
    "GET /v1/models",
    "GET /v1/models/{model_id}",
}
CLAUDE_PARTIAL = {
    "model",
    "tools",
    "tool_choice",
    "thinking",
    "output_config",
    "metadata",
    "max_tokens",
    "image",
    "document",
    "tool_result",
    "thinking",
    "redacted_thinking",
    "server_tool_use",
    "web_search_tool_result",
    "web_fetch_tool_result",
    "stop_details",
    "usage",
    "capabilities",
    "max_input_tokens",
    "max_tokens",
    "input_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "service_tier",
    "server_tool_use",
    "cache_creation",
    "eager_input_streaming",
    "temperature",
    "top_p",
    "top_k",
}
CLAUDE_IGNORED = {
    "cache_control",
    "citations",
    "speed",
    "inference_geo",
    "thread",
    "fallbacks",
    "diagnostics",
    "container",
    "mcp_servers",
    "context_management",
    "context",
    "store",
    "encrypted_index",
    "user_profile_id",
    "anthropic-user-profile-id",
    "anthropic-workspace-id",
    "file_id",
    "iterations",
    "refusal",
    "output_format",
    "display",
    "tool_reference",
    "search_result",
    "compaction",
    "advisor",
    "defer_loading",
    "allowed_callers",
    "billing_policy",
    "cache_diagnostics",
    "code_execution",
    "computer_use",
    "tool_search",
    "skills",
    "mcp_tool",
}
# request_id is part of the node's error envelope (CL-29).
CLAUDE_WORKS = {
    "messages",
    "content",
    "role",
    "type",
    "text",
    "system",
    "stream",
    "stop_sequences",
    "stop_reason",
    "stop_sequence",
    "id",
    "display_name",
    "created_at",
    "data",
    "has_more",
    "first_id",
    "last_id",
    "limit",
    "before_id",
    "after_id",
    "model_id",
    "anthropic-version",
    "anthropic-beta",
    "x-api-key",
    "authorization",
    "error",
    "message",
    "request-id",
    "output_tokens",
}
OPENAI_TARGETS = {
    "POST /v1/chat/completions",
    "POST /v1/responses",
    "GET /v1/models",
    "GET /v1/models/{model}",
    "POST /v1/embeddings",
    "POST /v1/audio/transcriptions",
    "POST /v1/audio/speech",
}
OPENAI_UNSUPPORTED_FIELDS = {
    "background",
    "conversation",
    "previous_response_id",
    "store",
    "metadata",
    "truncation",
    "service_tier",
    "safety_identifier",
    "prompt_cache_key",
    "prompt_cache_retention",
    "user",
    "prediction",
    "web_search_options",
    "include",
    "top_logprobs",
    "logprobs",
    "modalities",
    "audio",
    "reasoning_effort",
    "reasoning",
    "prompt",  # JSON reusable prompt IDs have no local equivalent.
}
OPENAI_CORE_FIELDS = {
    "model",
    "input",
    "instructions",
    "messages",
    "content",
    "role",
    "stream",
    "stream_options",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "max_output_tokens",
    "max_completion_tokens",
    "max_tokens",
    "stop",
    "temperature",
    "top_p",
    "response_format",
    "text",
    "type",
    "id",
    "output",
    "choices",
    "usage",
    "object",
    "created",
    "created_at",
    "finish_reason",
    "index",
    "delta",
    "arguments",
    "function",
    "tool_calls",
    "name",
    "parameters",
    "strict",
    "description",
    "refusal",
    "error",
    "status",
    "data",
    "owned_by",
    "input_tokens",
    "output_tokens",
    "total_tokens",
    "prompt_tokens",
    "completion_tokens",
    "encoding_format",
    "dimensions",
    "embedding",
    "file",
    "language",
    "response_format",
    "voice",
}
# What the node does with a path the words in it do not tell; the first pattern that fits counts.
# The betas' own types and the streamed copies of an answer's parts are read as the plain ones.
MESSAGE = r"<Message>\.(<RawMessage(Start|Delta)Event>\.(message\.|delta\.)?)?"
BLOCK = (
    r"<Message>\.(<RawContentBlockStartEvent>\.content_block"
    r"|(<RawMessageStartEvent>\.message\.)?content)"
)
STREAM_PARTS = (
    r"\.(index|delta|content_block)"
    r"(\.<(TextDelta|InputJSONDelta|TextBlock)>(\.partial_json)?)?"
)
CLAUDE_KNOWN = (
    (r"thinking\.<ThinkingConfig\w+>\.display\.=omitted", PARTLY),
    (
        r"messages\.<\w+MessageParam>\.content\.<(ContainerUpload|Fallback)BlockParam>.*",
        UNSUPPORTED,
    ),
    (
        r"messages\.<\w+MessageParam>\.content\.((<(Request)?Document(Block|BlockParam)>"
        r"|<WebFetchToolResultBlockParam>\.content\.<WebFetchBlockParam>\.content)\.source"
        r"\.<ContentBlockSource>\.content\.)?<ImageBlockParam>\.source\.<Base64ImageSource>"
        r"\.media_type\.=image/gif",
        UNSUPPORTED,
    ),
    (
        r"messages\.<\w+MessageParam>\.content\.<WebFetchToolResultBlockParam>\.content"
        r"\.<WebFetchBlockParam>\.content\.source\.<ContentBlockSource>\.content"
        r"\.<ImageBlockParam>.*",
        UNSUPPORTED,
    ),
    (r"400:(available_tools_limit_exceeded|image_dimensions_too_large)", UNSUPPORTED),
    (rf"<Message>(\.<Raw\w+Event>({STREAM_PARTS})?)?", WORKS),
    (r"<Message>\.<RawContentBlockDeltaEvent>\.delta\.<SignatureDelta>(\.signature)?", PARTLY),
    (
        r"<Message>\.<RawContentBlockDeltaEvent>\.delta\.<ThinkingDelta>\.estimated_tokens",
        UNSUPPORTED,
    ),
    (
        rf"{BLOCK}\.<(MCPTool\w+|AdvisorToolResultBlock|FallbackBlock|ContainerUploadBlock)>.*",
        UNSUPPORTED,
    ),
    (rf"{BLOCK}\.<ToolUseBlock>\.(caller|toolset_name).*", UNSUPPORTED),
    (rf"{MESSAGE}(input_transformations|usage\.fallback_credit)(\..*)?", UNSUPPORTED),
    (rf"{MESSAGE}stop_reason\.=schema_enforcement_failed", UNSUPPORTED),
    (r"<MessageTokensCount>", PARTLY),
    (r"<ModelInfo>(\.lifecycle(\.=active)?)?", WORKS),
    (r"data\.(allowed_fallback_models|line\.=.*|lifecycle\.=(deprecated|retired))", UNSUPPORTED),
)
# A vendor's untyped payload (tool input, schema, metadata) has a row for the map itself.
# OpenAPI component references have their target rows in the same table.


def claude_state(route, kind, path):
    if route.split("?")[0] not in CLAUDE_TARGETS:
        return UNSUPPORTED
    plain = path.replace("<Beta", "<")
    for pattern, target in CLAUDE_KNOWN:
        if re.fullmatch(pattern, plain):
            return target
    words = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", path).lower()
    if any(re.search(rf"\b{re.escape(key)}\b", words) for key in CLAUDE_IGNORED):
        return UNSUPPORTED
    if "request_id" in words and kind == "response":
        return WORKS
    if kind == "error":
        return PARTLY if path.partition(":")[2] in CLAUDE_VALIDATION_CODES else UNSUPPORTED
    if any(
        key in words
        for key in (
            "citation",
            "file_image",
            "file_document",
            "web_fetch_tool_result_error",
            "mcp_tool",
            "code_execution",
            "computer_use",
            "tool_search",
            "compaction",
        )
    ):
        return UNSUPPORTED
    if route.endswith("/count_tokens") and kind != "header":
        return PARTLY
    parts = set(re.findall(r"[\w-]+", path))
    if "capabilities" in parts or parts & CLAUDE_PARTIAL:
        return PARTLY
    if "tools" in parts or re.search(r"(Tool|Thinking|Image|Document)", path):
        return PARTLY
    if parts & CLAUDE_WORKS:
        return WORKS
    return UNSUPPORTED


class Field:
    """One bullet of a Claude reference page and the bullets nested in it."""

    def __init__(self, name, kind="", route="", types=()):
        self.name = name
        self.kind = kind
        self.route = route
        self.types = types
        self.children = []


def claude_field(label, status):
    """Return a bullet's case name and the reference types it names, or None for prose."""
    if status:
        return f"{status}:{label}", ()
    if field := NAME.fullmatch(label):
        types = () if field[2].startswith('"') else tuple(dict.fromkeys(TYPE.findall(field[2])))
        return field[1], types
    if variant := OBJECT.fullmatch(label):
        return f"<{variant[1]}>", (variant[1],)
    if re.fullmatch(r'"[\w.+/-]+"', label):
        return "=" + label.strip('"'), ()
    return None


def claude_aliases(source):
    """Index the types a resource page defines as a list of values.

    An operation page can name such a type without its values.
    """
    aliases = {}
    for line in source.splitlines():
        if alias := ALIAS.fullmatch(line):
            values = re.findall(r'"([^"]+)"', alias[2])
            aliases.setdefault(alias[1], [Field(f"={value}") for value in values])
    return aliases


def claude_types(fields, aliases):
    """Index the page's written-out types, after the types defined as a list of values.

    The reference writes out a type once per page. Later fields of the same type
    carry its name with no nested bullets.
    """
    types = {}
    pending = list(reversed(fields))
    while pending:
        field = pending.pop()
        if field.children and len(field.types) == 1:
            types.setdefault(field.types[0], field.children)
        pending.extend(reversed(field.children))
    return aliases | types


def claude_paths(field, types, prefix="", active=()):
    """Yield every path below a field, writing out types the page only names.

    A type nested in itself ends at its own row.
    """
    path = f"{prefix}.{field.name}" if prefix else field.name
    yield path, field.name
    children = field.children
    if not children and len(field.types) == 1 and field.types[0] not in active:
        children = types.get(field.types[0], ())
    elif not children and len(field.types) > 1:
        children = [Field(f"<{name}>", types=(name,)) for name in field.types if name in types]
    for child in children:
        yield from claude_paths(child, types, path, (*active, *field.types))


def claude_page_rows(fields, rows, betas, aliases):
    types = claude_types(fields, aliases)
    for top in fields:
        for path, name in claude_paths(top, types):
            if path.startswith("anthropic-beta.="):
                betas.add(name.removeprefix("="))
                continue
            target = claude_state(top.route, top.kind, path)
            if top.route.split("?")[0] not in CLAUDE_TARGETS:
                variant_path = re.search(r"<[^<>]+>(?:\.[^<>]+)?$", path)
                if variant_path:
                    path = variant_path[0]
            rows["claude", top.kind, top.route, path] = target


def claude_rows(source):
    rows = {}
    betas = set()
    aliases = claude_aliases(source)
    page = ""
    route = ""
    kind = ""
    fence = False
    stack = []
    fields = []
    for line in source.splitlines():
        if line.startswith("url: "):
            claude_page_rows(fields, rows, betas, aliases)
            fields = []
            page = line.removeprefix("url: ").split("?")[0]
            route = kind = ""
            fence = False
            stack.clear()
        if not page.startswith(CLAUDE_API):
            continue
        slug = page.removeprefix(CLAUDE_API)
        if "anthropic-beta" in line:
            betas.update(BETA.findall(line))
        if line.startswith("```"):
            fence = not fence
        operation = CLAUDE_ROUTE.fullmatch(line)
        if operation and not fence:
            method, path = operation.groups()
            route = f"{method} {path}"
            if slug.startswith("beta/") and "?" not in route:
                route += "?beta=true"
            rows["claude", "route", route, "-"] = (
                PARTLY if route.split("?")[0] in CLAUDE_TARGETS else UNSUPPORTED
            )
            kind = ""
            stack.clear()
            continue
        heading = HEADING.fullmatch(line)
        if heading and not fence:
            title = heading[1].lower()
            sections = {
                "headers": "header",
                "query parameters": "query",
                "path parameters": "path",
                "body parameters": "body",
                "request body": "body",
                "returns": "response",
                "errors": "error",
                "form parameters": "body",
                "multipart form": "body",
                "form data": "body",
                "body": "body",
            }
            kind = sections.get(title, "")
            if title.startswith("returns") or title.startswith("response headers"):
                kind = "response"
            elif "- " in title and title.endswith(" response"):
                kind = "response"
            stack.clear()
            continue
        if not route or not kind or fence:
            continue
        bullet = BULLET.fullmatch(line)
        if not bullet:
            continue
        indent, label, status = bullet.groups()
        depth = len(indent)
        named = claude_field(label, status)
        if not named or (kind == "error" and not status):
            continue
        while stack and stack[-1][0] >= depth:
            stack.pop()
        field = Field(named[0], kind, route, named[1])
        (stack[-1][1].children if stack else fields).append(field)
        stack.append((depth, field))
    claude_page_rows(fields, rows, betas, aliases)
    for beta in betas:
        rows["claude", "beta", "anthropic-beta", beta] = claude_beta_state(beta)
    return rows


def claude_beta_state(beta):
    mapped = (
        "prompt-caching-",
        "interleaved-thinking-",
        "fine-grained-tool-streaming-",
        "token-efficient-tools-",
        "context-1m-",
        "structured-outputs-",
        "web-fetch-",
        "web-search-",
        "output-300k-",
        "effort-",
        "mid-conversation-system-clear-at-",
    )
    return PARTLY if beta.startswith(mapped) else UNSUPPORTED


def openai_rows(source):
    schema = yaml.safe_load(source)
    rows = {}
    components = schema["components"]
    reached = set()

    def state(route, supported, kind, name, path):
        if not supported:
            return UNSUPPORTED
        if name in OPENAI_UNSUPPORTED_FIELDS and not (
            name == "prompt" and ("/audio/" in route or "CreateTranscription" in route)
        ):
            return UNSUPPORTED
        if any(
            key in path.lower()
            for key in (
                "computeruse",
                "computertool",
                "codeinterpreter",
                "filesearch",
                "mcp",
                "websearch",
                "imagegeneration",
            )
        ):
            return UNSUPPORTED
        if kind in {"response-header", "status"}:
            return PARTLY
        return WORKS if name in OPENAI_CORE_FIELDS else PARTLY

    def add(kind, scope, field, value):
        key = ("openai", kind, scope, field)
        if key not in rows or rows[key] == UNSUPPORTED:
            rows[key] = value

    def walk(node, scope, path, supported, kind):
        if not isinstance(node, dict):
            return
        if ref := node.get("$ref"):
            name = ref.removeprefix("#/components/")
            supported = state(scope, supported, kind, name, name) != UNSUPPORTED
            add("ref", scope, f"{path}/{name}", PARTLY if supported else UNSUPPORTED)
            if supported and name not in reached and ref.startswith("#/components/"):
                reached.add(name)
                category, member = name.split("/", 1)
                walk(components[category][member], name, "", True, "field")
        for prop, subnode in node.get("properties", {}).items():
            field = f"{path}/{prop}"
            disposition = state(scope, supported, kind, prop, field)
            add(kind, scope, field, disposition)
            walk(subnode, scope, field, disposition != UNSUPPORTED, kind)
        for keyword in ("items", "additionalProperties", "unevaluatedProperties", "not"):
            if keyword in node:
                walk(node[keyword], scope, f"{path}/{keyword}", supported, kind)
        for keyword in ("allOf", "anyOf", "oneOf", "prefixItems"):
            for index, variant in enumerate(node.get(keyword, [])):
                walk(variant, scope, f"{path}/{keyword}/{index}", supported, kind)
        for enum in node.get("enum", []):
            value = str(enum)
            if re.fullmatch(r"[\w.:/+ -]{1,140}", value):
                add(
                    "value",
                    scope,
                    f"{path}/={value}",
                    state(scope, supported, kind, value, path + "/" + value),
                )
        constant = str(node.get("const", ""))
        if constant and re.fullmatch(r"[\w.:/+ -]{1,140}", constant):
            add(
                "value",
                scope,
                f"{path}/={constant}",
                state(scope, supported, kind, constant, path + "/" + constant),
            )
        for name, header in node.get("headers", {}).items():
            field = f"{path}/header/{name}"
            add(
                "response-header",
                scope,
                field if path else name,
                state(scope, supported, "response-header", name, name),
            )
            walk(header, scope, field, supported, "response-header")
        for media_type, value in node.get("content", {}).items():
            walk(value, scope, f"{path}/{media_type}", supported, kind)
        if "schema" in node:
            walk(node["schema"], scope, path, supported, kind)

    for path, pathitem in schema["paths"].items():
        for method, operation in pathitem.items():
            if method not in HTTP_METHODS:
                continue
            route = f"{method.upper()} /v1{path}"
            supported = route in OPENAI_TARGETS
            add("route", route, "-", PARTLY if supported else UNSUPPORTED)
            for parameter in pathitem.get("parameters", []) + operation.get("parameters", []):
                location = parameter.get("in", "parameter")
                name = parameter.get("name", parameter.get("$ref", ""))
                add(location, route, name, state(route, supported, location, name, name))
                walk(parameter, route, f"/{location}/{name}", supported, location)
            walk(operation.get("requestBody"), route, "/request", supported, "body")
            for status, response in operation.get("responses", {}).items():
                add(
                    "status",
                    route,
                    str(status),
                    state(route, supported, "status", str(status), str(status)),
                )
                walk(response, route, f"/response/{status}", supported, "response")
                for name in response.get("headers", {}):
                    add(
                        "response-header",
                        route,
                        name,
                        state(route, supported, "response-header", name, name),
                    )
    for category in ("schemas", "parameters", "headers", "responses", "requestBodies"):
        for name, definition in components.get(category, {}).items():
            scope = f"{category}/{name}"
            if scope not in reached:
                walk(definition, scope, "", False, "field")
    return rows


CLAUDE_VALIDATION_CODES = {
    "invalid_max_tokens",
    "image_too_large",
    "prompt_too_long",
    "request_too_large",
    "unsupported_model",
    "thinking_not_supported",
    "invalid_output_format",
    "thinking_blocks_modified",
}
CLAUDE_CORE_ERRORS = {
    "invalid_request_error",
    "authentication_error",
    "permission_error",
    "not_found_error",
    "request_too_large",
    "api_error",
    "overloaded_error",
    "rate_limit_error",
}
OPENAI_BILLING_CODES = {
    "credit_balance_exhausted",
    "organization_spend_limit_exceeded",
    "project_spend_limit_exceeded",
    "api_key_spend_limit_exceeded",
    "organization_usage_limit_exceeded",
    "insufficient_quota",
}


def supplement(rows, folder):
    def read(name):
        return (folder / name).read_text()

    def add(vendor, kind, scope, case, target):
        rows[vendor, kind, scope, case] = target

    for status, error in re.findall(r"^\* (\d{3}) - `([a-z_]+)`:", read("claude-errors.md"), re.M):
        state = (
            WORKS
            if error in CLAUDE_CORE_ERRORS
            else PARTLY
            if error == "timeout_error"
            else UNSUPPORTED
        )
        add("claude", "error", "HTTP", f"{status}:{error}", state)
    for code in set(re.findall(r'`error_code: "([a-z_]+)"`', read("claude-shared.md"))):
        add(
            "claude",
            "error-code",
            "HTTP",
            code,
            PARTLY if code in CLAUDE_VALIDATION_CODES else UNSUPPORTED,
        )
    for error in set(re.findall(r'^  - `"([a-z_]+_error)"`$', read("claude-shared.md"), re.M)):
        state = (
            WORKS
            if error in CLAUDE_CORE_ERRORS
            else PARTLY
            if error == "timeout_error"
            else UNSUPPORTED
        )
        add("claude", "error-type", "HTTP", error, state)
    for field in (
        "type",
        "error.type",
        "error.message",
        "request_id",
        "error.details",
        "error.details.error_code",
    ):
        add(
            "claude",
            "response",
            "HTTP error",
            field,
            UNSUPPORTED if field.startswith("error.details") else WORKS,
        )
    for status, description in re.findall(
        r"^\| \[?(\d{3}) - ([^|]+)", read("openai-errors.md"), re.M
    ):
        name = description.strip()
        state = (
            UNSUPPORTED
            if any(
                term in name.lower()
                for term in ("spend", "usage limit", "credit", "organization", "country", "ip not")
            )
            else PARTLY
            if status in {"429", "503"}
            else WORKS
        )
        case = re.sub(r"[^a-z0-9]+", "_", name.split("](")[0].lower()).strip("_")
        add("openai", "error", "HTTP", f"{status}:{case}", state)
    codes = (
        set(re.findall(r"\*\*Code:\*\* `([a-z_]+)`", read("openai-errors.md")))
        | OPENAI_BILLING_CODES
    )
    for code in sorted(codes):
        add(
            "openai",
            "error-code",
            "HTTP",
            code,
            UNSUPPORTED if code in OPENAI_BILLING_CODES else PARTLY,
        )
    for vendor, headers in {
        "claude": {
            "request-id": WORKS,
            "retry-after": PARTLY,
            "x-should-retry": PARTLY,
            "anthropic-organization-id": UNSUPPORTED,
            "anthropic-workspace-id": UNSUPPORTED,
        },
        "openai": {
            "x-request-id": WORKS,
            "retry-after": PARTLY,
            "retry-after-ms": PARTLY,
            "openai-organization": UNSUPPORTED,
            "openai-processing-ms": PARTLY,
            "openai-version": PARTLY,
            "x-client-request-id": PARTLY,
        },
    }.items():
        pattern = r"\b(?:anthropic|x)-ratelimit-[a-z]+(?:-[a-z]+)*\b"
        names = set(re.findall(pattern, read(vendor + "-limits.md")))
        for header, target in (dict.fromkeys(names, UNSUPPORTED) | headers).items():
            add(vendor, "response-header", "HTTP", header, target)
    for vendor, headers in {
        "claude": {
            "x-api-key": WORKS,
            "authorization": WORKS,
            "anthropic-version": WORKS,
            "anthropic-beta": PARTLY,
            "anthropic-user-profile-id": UNSUPPORTED,
            "anthropic-workspace-id": UNSUPPORTED,
        },
        "openai": {
            "authorization": WORKS,
            "openai-organization": UNSUPPORTED,
            "openai-project": UNSUPPORTED,
            "openai-beta": UNSUPPORTED,
            "x-client-request-id": PARTLY,
        },
    }.items():
        for header, target in headers.items():
            add(vendor, "header", "HTTP", header, target)
    for version in ("2023-06-01", "2026-10-21"):
        add("claude", "version", "anthropic-version", version, WORKS)
    add("claude", "version", "anthropic-version", "2023-01-01", UNSUPPORTED)
    for field in ("temperature", "top_p", "top_k"):
        add("claude", "validation", "POST /v1/messages", f"2023-06-01:{field}:accepted", WORKS)
        add("claude", "validation", "POST /v1/messages", f"2026-10-21:{field}:400", WORKS)
    for field in ("assistant_document", "user_text_citations", "user_search_result_citations"):
        add("claude", "validation", "POST /v1/messages", f"2026-10-21:{field}:400", WORKS)
    add("claude", "query", "POST /v1/messages", "beta=true", WORKS)
    for event in (
        "message_start",
        "message_delta",
        "message_stop",
        "content_block_start",
        "content_block_delta",
        "content_block_stop",
        "ping",
        "error",
        "text_delta",
        "input_json_delta",
        "thinking_delta",
        "signature_delta",
        "citations_delta",
    ):
        state = (
            UNSUPPORTED
            if event == "citations_delta"
            else PARTLY
            if event in {"thinking_delta", "signature_delta"}
            else WORKS
        )
        add("claude", "event", "POST /v1/messages", event, state)
    stop_reasons = {
        "end_turn": WORKS,
        "max_tokens": WORKS,
        "stop_sequence": WORKS,
        "tool_use": WORKS,
        "pause_turn": PARTLY,
        "model_context_window_exceeded": PARTLY,
        "refusal": UNSUPPORTED,
    }
    for reason, state in stop_reasons.items():
        add("claude", "stop-reason", "POST /v1/messages", reason, state)
    add("openai", "event", "POST /v1/chat/completions", "[DONE]", WORKS)
    for status, target in {
        "401": WORKS,
        "403": WORKS,
        "404": WORKS,
        "409": UNSUPPORTED,
        "413": WORKS,
        "422": PARTLY,
        "429": PARTLY,
        "500": WORKS,
        "502": PARTLY,
        "503": WORKS,
        "504": PARTLY,
    }.items():
        add("openai", "status", "HTTP", status, target)
    for field in ("error", "error.type", "error.message", "error.code", "error.param"):
        add("openai", "response", "HTTP error", field, WORKS)
    for beta in set(BETA.findall(read("claude-stream.md"))):
        if not beta.startswith("claude-"):
            add("claude", "beta", "anthropic-beta", beta, claude_beta_state(beta))
    stream_payloads = {
        "message_start": ("type", "message"),
        "message_delta": (
            "type",
            "delta.stop_reason",
            "delta.stop_sequence",
            "delta.stop_details",
            "usage",
            "usage.input_tokens",
            "usage.output_tokens",
            "usage.cache_creation_input_tokens",
            "usage.cache_read_input_tokens",
            "usage.server_tool_use",
        ),
        "message_stop": ("type",),
        "content_block_start": ("type", "index", "content_block"),
        "content_block_delta": ("type", "index", "delta"),
        "content_block_stop": ("type", "index"),
        "ping": ("type",),
        "error": ("type", "error.type", "error.message"),
        "text_delta": ("type", "text"),
        "input_json_delta": ("type", "partial_json"),
        "thinking_delta": ("type", "thinking"),
        "signature_delta": ("type", "signature"),
        "citations_delta": ("type", "citation"),
    }
    for event, fields in stream_payloads.items():
        target = rows["claude", "event", "POST /v1/messages", event]
        for field in fields:
            add("claude", "event-field", event, field, target)


def capture_rows(rows, captures):
    for capture in json.loads(captures.read_text()):
        vendor = "openai" if capture["client"].startswith(("openai", "codex")) else "claude"
        for request in capture["requests"]:
            for beta in request["public_header_values"].get("anthropic-beta", []):
                rows["claude", "beta", "anthropic-beta", beta] = claude_beta_state(beta)
            for name in request["headers"]:
                key = vendor, "header", capture["client"], name
                if header := rows.get((vendor, "header", "HTTP", name)):
                    rows[key] = header
                elif name in {
                    "x-claude-code-session-id",
                    "session-id",
                    "thread-id",
                    "content-type",
                    "accept",
                }:
                    rows[key] = PARTLY
                else:
                    rows[key] = UNSUPPORTED


def write_table(rows, folder):
    scopes = {
        scope: index
        for index, scope in enumerate(sorted({(vendor, scope) for vendor, _, scope, _ in rows}), 1)
    }
    by_case = defaultdict(list)
    for (vendor, kind, scope, case), target in rows.items():
        by_case[vendor, kind, case, target].append(scopes[vendor, scope])
    with (folder / "scopes.tsv").open("w") as file:
        file.write("scope_id\tvendor\tscope\n")
        for (vendor, scope), index in scopes.items():
            file.write(f"{index}\t{vendor}\t{scope}\n")
    with (folder / "cases.tsv").open("w") as file:
        file.write("vendor\tkind\tcase\ttarget\tscope_ids\n")
        for key, ids in sorted(by_case.items()):
            assert key[-1] in ALLOWED
            file.write("\t".join((*key, ",".join(map(str, sorted(ids))))) + "\n")


def write_sources(source, folder):
    """Record which snapshots the tables come from."""
    with (folder / "sources.tsv").open("w") as file:
        file.write("source\turl\tbytes\tsha256\n")
        for name, url in SOURCES.items():
            data = (source / name).read_bytes()
            file.write(f"{name}\t{url}\t{len(data)}\t{hashlib.sha256(data).hexdigest()}\n")


def main():
    folder = Path(sys.argv[1])
    output = Path(sys.argv[2])
    output.mkdir(parents=True, exist_ok=True)
    claude = (folder / "claude-full.txt").read_text()
    openai = (folder / "openai.yaml").read_text()
    rows = claude_rows(claude) | openai_rows(openai)
    supplement(rows, folder)
    capture_rows(rows, Path(sys.argv[3]))
    write_table(rows, output)
    write_sources(folder, output)


if __name__ == "__main__":
    main()
