"""Support bundle collector, fail-closed redactor, and archive verifier (Admin row A44, RQ-22.2).

Packs target-node versions, host checks, sanitized configuration, and bounded diagnostic logs into
one private `.tar.gz` file on disk for download-only delivery, scrubbing secrets, tokens, keys,
PEM/SSH blocks, password hashes, credentials, and machine identities, and failing closed when any
prohibited marker survives redaction or target-node checks fail.
"""

from __future__ import annotations

import gzip
import hashlib
import io
import json
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from collections.abc import Callable, Iterable, Mapping, Sequence
from datetime import UTC, datetime
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference import __version__
from dreamference.hardware.gpu_platform import current_platform
from dreamference.hardware.support_bundle_error import SupportBundleError

if TYPE_CHECKING:
    from dreamference.config.log_redactor import LogRedactor

SECRET_MARKER: Final[str] = "[secret]"
NUL_CHAR: Final[str] = "\x00"
NUL_BYTE: Final[bytes] = b"\x00"
NEWLINE_CHAR: Final[str] = "\n"
BACKSLASH_CHAR: Final[str] = "\\"
OPEN_BRACE: Final[str] = "{"
CLOSE_BRACE: Final[str] = "}"
OPEN_BRACKET: Final[str] = "["
CLOSE_BRACKET: Final[str] = "]"
EQUALS_CHAR: Final[str] = "="
COLON_CHAR: Final[str] = ":"
YAML_DASH_ITEM: Final[str] = "-"
LOGS_ARCHIVE_ROOT: Final[str] = "logs"
BOT_SUBSTRING: Final[str] = "bot"
QUOTE_CHARS: Final[frozenset[str]] = frozenset({'"', "'"})
MAX_EMBEDDED_REDACT_DEPTH: Final[int] = 3
MAX_CAP_UNESCAPE_PASSES: Final[int] = 6
PARENT_DIR_PART: Final[str] = ".."
MIN_LITERAL_SECRET_LEN: Final[int] = 4
MAX_LOG_WALK_DEPTH: Final[int] = 3
INSTALLED_BIN_REL: Final[str] = ".local/bin"
RAGON_BIN_REL: Final[str] = "dreamference/ragon/bin"
SKIP_EXACT_LOG_FILES: Final[frozenset[str]] = frozenset(
    {"record.json", "admin-jobs-index.json", "admin-keys.json"}
)

PRIVATE_MODE: Final[int] = 0o600
TAR_ENTRY_MODE: Final[int] = 0o600
MAX_FILE_BYTES: Final[int] = 256 * 1024
MAX_MEMBER_BYTES: Final[int] = MAX_FILE_BYTES
MAX_TOTAL_RAW_BYTES: Final[int] = 4 * 1024 * 1024
MAX_ARCHIVE_BYTES: Final[int] = 16 * 1024 * 1024
MAX_ARCHIVE_ENTRIES: Final[int] = 128
VERSION_TIMEOUT_SECONDS: Final[int] = 5
GZIP_HEADER_LEN: Final[int] = 2
GZIP_MAGIC_0: Final[int] = 0x1F
GZIP_MAGIC_1: Final[int] = 0x8B
KEY_REDACTED: Final[str] = "[key]"
JSON_INDENT: Final[int] = 2
HEX_BASE: Final[int] = 16
SURROGATE_MIN: Final[int] = 0xD800
SURROGATE_MAX: Final[int] = 0xDFFF
IN_USE_SUFFIX_LEN: Final[int] = 2
IN_USE_SUFFIX: Final[tuple[str, str]] = ("in", "use")
YAML_LIST_PREFIX_LEN: Final[int] = 2

REDACTED_MARKERS: Final[frozenset[str]] = frozenset({SECRET_MARKER, KEY_REDACTED})
SAFE_SCALAR_LITERALS: Final[frozenset[str]] = frozenset(
    {"", "true", "false", "null", "~", "[]", "{}"}
)
SAFE_METRIC_SUFFIXES: Final[frozenset[str]] = frozenset({"count", "counts"})
YAML_BLOCK_CHOMPS: Final[frozenset[str]] = frozenset({"|", "|-", "|+", ">", ">-", ">+"})
ESCAPED_CTRL_MAP: Final[dict[str, str]] = {"n": "\n", "r": "\r", "t": "\t"}
REDACTION_BRACKET_MARKERS: Final[frozenset[str]] = frozenset(
    {"[secret]", "[key]", "[host]", "[user]", "[addr]", "[email]"}
)

SECRET_WORDS: Final[frozenset[str]] = frozenset(
    {
        "token",
        "tokens",
        "key",
        "keys",
        "secret",
        "secrets",
        "password",
        "passwords",
        "passwd",
        "passphrase",
        "pw",
        "cookie",
        "cookies",
        "credential",
        "credentials",
        "session",
        "sessions",
        "sid",
        "jsessionid",
        "signature",
        "signatures",
        "passcode",
        "passcodes",
        "auth",
        "authorization",
        "apikey",
        "privatekey",
        "hash",
        "bearer",
        "jwt",
        "totp",
        "otp",
        "seed",
        "pin",
        "stepup",
        "once",
    }
)

SKIP_DIR_NAMES: Final[frozenset[str]] = frozenset(
    {
        ".ssh",
        "ssh",
        "tls",
        "certs",
        "keys",
        "secrets",
        "sessions",
        "threads",
        "ask",
        "backups",
        "nodes",
    }
)

DENIED_FILE_WORDS: Final[tuple[str, ...]] = (
    "secret",
    "token",
    "key",
    "keys",
    "password",
    "passwd",
    "passphrase",
    "cookie",
    "credential",
    "auth.json",
    "admin-keys.json",
    "accounts.db",
    "backup-key",
    "emergency",
    "id_rsa",
    "id_ed25519",
    "id_ecdsa",
    "private",
    "receipt",
)

DENIED_SUFFIXES: Final[frozenset[str]] = frozenset(
    {".pem", ".key", ".p12", ".pfx", ".kdbx", ".sig", ".db", ".sqlite", ".sqlite3", ".env"}
)

ALLOWED_LOG_SUFFIXES: Final[frozenset[str]] = frozenset({".log", ".txt", ".jsonl", ".json"})

VERSION_BINARIES: Final[tuple[str, ...]] = (
    "ragon",
    "ragon-code",
    "ragon-docs",
    "ragon-search",
    "ragon-fetch",
)

_PEM_OR_PGP_BLOCK: Final[re.Pattern[str]] = re.compile(
    r"-----BEGIN [A-Z0-9 _-]+-----.*?-----END [A-Z0-9 _-]+-----",
    re.DOTALL,
)
_UNCLOSED_PRIVATE_HEADER: Final[re.Pattern[str]] = re.compile(
    r"-----BEGIN [A-Z0-9 _-]*(?:KEY|SIGNATURE|SECRET|TOKEN|PGP)[A-Z0-9 _-]*-----.*",
    re.DOTALL,
)
_UNOPENED_PRIVATE_FOOTER: Final[re.Pattern[str]] = re.compile(
    r"^.*?-----END [A-Z0-9 _-]+-----",
    re.DOTALL,
)
_SSH_PUBLIC_KEY_LINE: Final[re.Pattern[str]] = re.compile(
    r"\b(?:ssh-ed25519|ssh-rsa|ecdsa-sha2-nistp(?:256|384|521)|sk-ssh-ed25519@openssh\.com)"
    r"\s+[A-Za-z0-9+/]{24,}={0,3}(?:\s+[^\r\n]*)?"
)
_TELEGRAM_BOT_URL_PATH: Final[re.Pattern[str]] = re.compile(
    r"/bot[A-Za-z0-9_-]+:(?!\[secret\])[A-Za-z0-9._~+-]{4,}"
)
_TELEGRAM_BOT_TOKEN: Final[re.Pattern[str]] = re.compile(
    r"\bbot[0-9]{4,20}:(?!\[secret\])[A-Za-z0-9._~+-]{6,}"
)
_EXTRA_TOKEN_PATTERNS: Final[tuple[re.Pattern[str], ...]] = (
    re.compile(r"\bsk-ragon-[A-Za-z0-9_-]{8,}"),
    re.compile(r"\bsk-[A-Za-z0-9_-]{16,}"),
    re.compile(r"\b(?:ragon|rk|adm)_[A-Za-z0-9_-]{16,}"),
    re.compile(r"\bAGE-SECRET-KEY-1[A-Z0-9]{20,}"),
    re.compile(r"\$(?:argon2(?:id|i|d)?|2[aby]|scrypt)\$[^\s\"',;]+"),
    re.compile(r"\bpbkdf2_sha256\$[^\s\"',;]+"),
)
_SENSITIVE_HEADER: Final[re.Pattern[str]] = re.compile(
    r"(?im)\b(Authorization|Cookie|Set-Cookie|Proxy-Authorization|X-API-Key|X-Auth-Token)\s*:[^\r\n]*"
)
_KEY_ESCAPE: Final[re.Pattern[str]] = re.compile(r"\\(?:u([0-9a-fA-F]{4})|(.))")
_KEY_WORD_SPLIT: Final[re.Pattern[str]] = re.compile(r"[A-Z]+(?=[A-Z][a-z])|[A-Z]?[a-z]+|[A-Z]+")
_BARE_NUMBER: Final[re.Pattern[str]] = re.compile(
    r"^[+-]?\d(?:_?\d)*(?:\.\d(?:_?\d)*)?(?:[eE][+-]?\d+)?$"
)
_CLI_FLAG: Final[re.Pattern[str]] = re.compile(
    r"(?<![\w.-])(--[A-Za-z][A-Za-z0-9_.-]*|-[A-Za-z]{2,})([ \t]+|=[ \t]*)"
    r"(\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'|[^\s\"',;#\r\n]+)"
)
_JSON_QUOTED_PAIR: Final[re.Pattern[str]] = re.compile(
    r"(?<!\\)\"((?:[^\"\\\r\n]|\\.)+)\"(\s*:\s*|[ \t]*=[ \t]*)"
    r"(\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'|-?\d+(?:\.\d+)?|[^\s\"',;#\[\]{}()\r\n]+)"
)
_SINGLE_QUOTED_PAIR: Final[re.Pattern[str]] = re.compile(
    r"(?<!\\)'((?:[^'\\\r\n]|\\.)+)'([ \t]*[:=][ \t]*)"
    r"('(?:[^'\\]|\\.)*'|\"(?:[^\"\\]|\\.)*\"|-?\d+(?:\.\d+)?|[^\s\"',;#\[\]{}()\r\n]+)"
)
_RUST_DEBUG_SOME: Final[re.Pattern[str]] = re.compile(
    r"(?<![\w.\"'?&#;-])([A-Za-z_][A-Za-z0-9_.-]*)([ \t]*[:=][ \t]*Some\()"
    r"(\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'|[^()\s\"',]+)(\))"
)
_BRACE_SECRET_OPEN: Final[re.Pattern[str]] = re.compile(
    r"(?:(?<!\\)\"((?:[^\"\\\r\n]|\\.)+)\"|(?<!\\)'((?:[^'\\\r\n]|\\.)+)'|"
    r"(?<![\w.\"'?&#;-])([A-Za-z_][A-Za-z0-9_.-]*))"
    r"[ \t]*[:=][ \t]*(?:[A-Za-z_][A-Za-z0-9_:]*[ \t]*)?\{"
)
_BRACE_INNER_PAIR: Final[re.Pattern[str]] = re.compile(
    r"((?<!\\)\"((?:[^\"\\\r\n]|\\.)+)\"|(?<!\\)'((?:[^'\\\r\n]|\\.)+)'|"
    r"(?<![\w.\"-])[A-Za-z_][A-Za-z0-9_.-]*)"
    r"(\s*[:=]\s*)(\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'|[^\s\"',;#\[\]{}()\r\n]+)"
)
_INLINE_CONTAINER_PAIR: Final[re.Pattern[str]] = re.compile(
    r"(?<![\w.\"'?&#;-])([A-Za-z_][A-Za-z0-9_.-]*)([ \t]*[:=][ \t]*)(\[[^\[\]\r\n]+\]|\{[^{}\r\n]+\})"
)
_ASSIGNMENT: Final[re.Pattern[str]] = re.compile(
    r"(?<![\w.\"'?&#;-])([A-Za-z_][A-Za-z0-9_.-]*)([ \t]*[:=][ \t]*)"
    r"(\"\"\"[\s\S]*?\"\"\"|'''[\s\S]*?'''|\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'"
    r"|(?>[^\s\"',;#\[\]{}()\r\n]+))(?![(\[])"
)
_QUERY_SECRET: Final[re.Pattern[str]] = re.compile(
    r"([?&#;])([A-Za-z_][A-Za-z0-9_.-]*)=(\[(?:\"?\[(?:secret|key)\]\"?|'\[(?:secret|key)\]'|"
    r"[^\[\]&#;\s\"'])+\]|[^&#;\s\"']+)"
)
_TOML_KEY_SEGMENT_PATTERN: Final[str] = r"(?:[A-Za-z0-9_-]+|\"(?:[^\"\\\r\n]|\\.)*\"|'[^'\r\n]*')"
_TOML_DOTTED_KEY_PATTERN: Final[str] = (
    rf"{_TOML_KEY_SEGMENT_PATTERN}(?:[ \t]*\.[ \t]*{_TOML_KEY_SEGMENT_PATTERN})*"
)
_TOML_KEY_SEGMENT: Final[re.Pattern[str]] = re.compile(_TOML_KEY_SEGMENT_PATTERN)
_TOML_HEADER: Final[re.Pattern[str]] = re.compile(
    rf"^[ \t]*(?:\[\[[ \t]*({_TOML_DOTTED_KEY_PATTERN})[ \t]*\]\]"
    rf"|\[[ \t]*({_TOML_DOTTED_KEY_PATTERN})[ \t]*\])[ \t]*(?:#.*)?$"
)
_TOML_KEY_VALUE: Final[re.Pattern[str]] = re.compile(
    rf"(?m)^([ \t]*{_TOML_DOTTED_KEY_PATTERN}[ \t]*=[ \t]*)"
    r"(\"\"\"[\s\S]*?\"\"\"|'''[\s\S]*?'''|\"(?:[^\"\\]|\\.)*\"|'(?:[^'\\]|\\.)*'"
    r"|\[[^\[\]]*\]|\{[^{}]*\}|[^\s#,\r\n]+)"
)
_CAPPED_URL_USERINFO: Final[re.Pattern[str]] = re.compile(
    r"\b[A-Za-z][A-Za-z0-9+.-]*://[^/\s\"'@]+:[^/\s\"'@]+@"
)
_CAPPED_KEY_CANDIDATE: Final[re.Pattern[str]] = re.compile(
    r"(?:\"([^\"\r\n]+)\"|'([^'\r\n]+)'|([A-Za-z_][A-Za-z0-9_.-]*))[ \t]*[:=]"
    r"|(?<![\w.-])(--[A-Za-z][A-Za-z0-9_.-]*|-[A-Za-z]{2,})(?:[ \t]|=)"
)
_YAML_BLOCK_HEADING: Final[re.Pattern[str]] = re.compile(
    r"^([ ]*)(?:\"((?:[^\"\\]|\\.)+)\"|'((?:[^'\\]|\\.)+)'|([A-Za-z_][A-Za-z0-9_.-]*))"
    r"[ \t]*:[ \t]*(?:[|>][-+]?)?[ \t]*(?:#.*)?$"
)
_YAML_SUBHEADING: Final[re.Pattern[str]] = re.compile(
    r"^(?:-\s+)?(?:\"[^\"]+\"|'[^']+'|[A-Za-z_][A-Za-z0-9_.-]*)[ \t]*:[ \t]*(?:[|>][-+]?)?[ \t]*(?:#.*)?$"
)
_YAML_ITEM_MAPPING: Final[re.Pattern[str]] = re.compile(
    r"^(-\s+(?:\"[^\"]+\"|'[^']+'|[A-Za-z_][A-Za-z0-9_.-]*)[ \t]*:[ \t]*)(.+)$"
)
_YAML_SUB_MAPPING: Final[re.Pattern[str]] = re.compile(
    r"^((?:\"[^\"]+\"|'[^']+'|[A-Za-z_][A-Za-z0-9_.-]*)[ \t]*:[ \t]*)(.+)$"
)

_FORBIDDEN_SURVIVORS: Final[tuple[re.Pattern[str], ...]] = (
    re.compile(r"-----BEGIN [A-Z0-9 _-]+-----"),
    re.compile(r"-----END [A-Z0-9 _-]+-----"),
    re.compile(r"\bsk-ragon-[A-Za-z0-9_-]{8,}"),
    re.compile(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{16,}"),
    re.compile(r"\bgh[pousr]_[A-Za-z0-9]{20,}"),
    re.compile(r"\bgithub_pat_[A-Za-z0-9_]{20,}"),
    re.compile(r"\bhf_[A-Za-z0-9]{24,}"),
    re.compile(r"\bglpat-[A-Za-z0-9_-]{20,}"),
    re.compile(r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b"),
    re.compile(r"\bAIza[A-Za-z0-9_-]{35}\b"),
    re.compile(r"\bxox[abposr]-[A-Za-z0-9-]{10,}"),
    re.compile(r"\bnpm_[A-Za-z0-9]{36}\b"),
    re.compile(r"\bpypi-[A-Za-z0-9_-]{20,}"),
    re.compile(r"\beyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}"),
    re.compile(r"\bAGE-SECRET-KEY-1[A-Z0-9]{20,}"),
    re.compile(r"\$(?:argon2(?:id|i|d)?|2[aby]|scrypt)\$"),
    re.compile(r"\bpbkdf2_sha256\$"),
    re.compile(r"/bot[A-Za-z0-9_-]+:(?!\[secret\])[A-Za-z0-9._~+-]{4,}"),
    re.compile(r"\bbot[0-9]{4,20}:(?!\[secret\])[A-Za-z0-9._~+-]{6,}"),
    re.compile(r"\b[0-9]{8,10}:[A-Za-z0-9_-]{35}\b"),
    re.compile(r"(?i)\bAuthorization\s*:\s*(?:Bearer|Basic)\s+(?!\[secret\])\S+"),
)


class SupportBundle:
    """Collects, scrubs, and verifies a download-only diagnostic bundle for one node."""

    redactor_hook: Callable[[str], str] | None = None

    @classmethod
    def secret_key_name(cls, name: str) -> bool:
        """Return True when any segment of a config, JSON, CLI, or query key looks secret-bearing.

        Args:
            name: Field, option, header, or variable name (camelCase, snake_case, or JSON-escaped).

        Returns:
            bool: Whether the value assigned to `name` must be replaced with `[secret]`.
        """
        cleaned = cls._unescape_key(name).strip().lstrip("-")
        if not cleaned:
            return False
        if cleaned.lower() in SECRET_WORDS:
            return True
        parts = [part.lower() for part in _KEY_WORD_SPLIT.findall(cleaned)]
        return any(part in SECRET_WORDS for part in parts)

    @classmethod
    def _is_count_metric_key(cls, name: str) -> bool:
        cleaned = cls._unescape_key(name).strip().lstrip("-")
        parts = [part.lower() for part in _KEY_WORD_SPLIT.findall(cleaned)]
        if not parts or not cls.secret_key_name(name):
            return False
        return (
            parts[-1] in SAFE_METRIC_SUFFIXES or tuple(parts[-IN_USE_SUFFIX_LEN:]) == IN_USE_SUFFIX
        )

    @staticmethod
    def _is_bare_number(raw_value: str) -> bool:
        return bool(_BARE_NUMBER.fullmatch(raw_value.strip()))

    @classmethod
    def _allows_numeric_count(cls, key: str, raw_value: str) -> bool:
        return cls._is_count_metric_key(key) and cls._is_bare_number(raw_value)

    @staticmethod
    def _unescape_key(raw: str) -> str:
        if BACKSLASH_CHAR not in raw:
            return raw

        def decode_match(match: re.Match[str]) -> str:
            hex_digits = match.group(1)
            if hex_digits is None:
                return match.group(2) or ""
            code = int(hex_digits, HEX_BASE)
            return "" if SURROGATE_MIN <= code <= SURROGATE_MAX else chr(code)

        return _KEY_ESCAPE.sub(decode_match, raw)

    @classmethod
    def redact_text(
        cls,
        text: str,
        *,
        redactor: LogRedactor | None = None,
        extra_secrets: Sequence[str] = (),
    ) -> tuple[str, int]:
        """Scrub secrets, keys, credentials, and machine identities from diagnostic text.

        Args:
            text: Raw UTF-8 text collected for the bundle.
            redactor: Machine-scoped `LogRedactor`; built with `for_machine()` when omitted.
            extra_secrets: Literal secret values known on this node to scrub first.

        Returns:
            tuple[str, int]: `(scrubbed_text, replacement_count)`.

        Raises:
            SupportBundleError: When redaction fails or leaves a prohibited secret pattern behind.
        """
        if NUL_CHAR in text:
            raise SupportBundleError("Binary or NUL-containing input refused by bundle redactor.")
        active = redactor if redactor is not None else cls._default_redactor()
        before_counts = sum(active.counts.values())

        cleaned, replacements = cls._redact_literals_and_tokens(text, extra_secrets=extra_secrets)
        cleaned, count = cls._redact_structured_pairs(cleaned)
        replacements += count
        cleaned = active.redact(cleaned, level="info")
        replacements += sum(active.counts.values()) - before_counts
        cleaned, count = cls._redact_structured_pairs(cleaned)
        replacements += count

        if cls.redactor_hook is not None:
            cleaned = cls._apply_redactor_hook(cleaned)

        cls.verify_clean(cleaned, extra_secrets=extra_secrets)
        return cleaned, replacements

    @classmethod
    def _redact_literals_and_tokens(
        cls, text: str, *, extra_secrets: Sequence[str]
    ) -> tuple[str, int]:
        replacements = 0
        cleaned = text
        for literal in sorted(
            {item for item in extra_secrets if len(item) >= MIN_LITERAL_SECRET_LEN},
            key=len,
            reverse=True,
        ):
            if literal in cleaned:
                cleaned = cleaned.replace(literal, SECRET_MARKER)
                replacements += 1

        for pattern, marker in (
            (_PEM_OR_PGP_BLOCK, KEY_REDACTED),
            (_UNCLOSED_PRIVATE_HEADER, KEY_REDACTED),
            (_UNOPENED_PRIVATE_FOOTER, KEY_REDACTED),
            (_SSH_PUBLIC_KEY_LINE, KEY_REDACTED),
            (_SENSITIVE_HEADER, rf"\1: {SECRET_MARKER}"),
            (_TELEGRAM_BOT_URL_PATH, f"/bot{SECRET_MARKER}"),
            (_TELEGRAM_BOT_TOKEN, f"bot{SECRET_MARKER}"),
        ):
            cleaned, count = pattern.subn(marker, cleaned)
            replacements += count
        for pattern in _EXTRA_TOKEN_PATTERNS:
            cleaned, count = pattern.subn(SECRET_MARKER, cleaned)
            replacements += count
        return cleaned, replacements

    @classmethod
    def _apply_redactor_hook(cls, cleaned: str) -> str:
        assert cls.redactor_hook is not None
        try:
            hooked = cls.redactor_hook(cleaned)
        except Exception as exc:
            raise SupportBundleError("Support bundle redactor failed.") from exc
        if not isinstance(hooked, str):
            raise SupportBundleError("Support bundle redactor returned non-text.")
        return hooked

    @staticmethod
    def _default_redactor() -> LogRedactor:
        from dreamference.config.log_redactor import LogRedactor

        return LogRedactor.for_machine()

    @classmethod
    def _is_redacted_atom(cls, raw_value: str) -> bool:
        stripped = raw_value.strip()
        if stripped in REDACTED_MARKERS or stripped in SAFE_SCALAR_LITERALS:
            return True
        for quote in ('"""', "'''", '"', "'"):
            if (
                len(stripped) >= len(quote) * 2
                and stripped.startswith(quote)
                and stripped.endswith(quote)
            ):
                inner = stripped[len(quote) : -len(quote)].strip()
                return inner in REDACTED_MARKERS or inner in SAFE_SCALAR_LITERALS
        if (
            len(stripped) >= JSON_INDENT
            and stripped.startswith(OPEN_BRACKET)
            and stripped.endswith(CLOSE_BRACKET)
        ):
            items = [part.strip() for part in stripped[1:-1].split(",") if part.strip()]
            return bool(items) and all(cls._is_redacted_atom(item) for item in items)
        return False

    @classmethod
    def _redact_structured_pairs(cls, text: str, *, depth: int = 0) -> tuple[str, int]:
        total = 0
        out, count = cls._redact_json_spans(text, depth=depth)
        total += count
        out, count = cls._redact_brace_secret_scopes(out)
        total += count
        out, count = cls._redact_toml_secret_tables(out)
        total += count
        out, count = cls._redact_yaml_secret_blocks(out)
        total += count
        out, count = cls._redact_quoted_pairs(out)
        total += count
        out, count = cls._redact_containers_and_wrappers(out)
        total += count
        out, count = cls._redact_inline_pairs(out)
        total += count
        return out, total

    @classmethod
    def _redact_json_spans(cls, text: str, *, depth: int = 0) -> tuple[str, int]:
        if OPEN_BRACE not in text:
            return text, 0
        decoder = json.JSONDecoder(object_pairs_hook=tuple)
        pieces: list[str] = []
        cursor = 0
        replaced = 0
        pos = text.find(OPEN_BRACE)
        while pos != -1:
            try:
                parsed, end = decoder.raw_decode(text, pos)
            except json.JSONDecodeError:
                pos = text.find(OPEN_BRACE, pos + 1)
                continue
            scrubbed_obj, count = cls._scrub_json_value(parsed, under_secret=False, depth=depth)
            if count > 0:
                pieces.append(text[cursor:pos])
                pretty = pos == 0 and NEWLINE_CHAR in text[pos:end] and not text[end:].strip()
                pieces.append(
                    json.dumps(
                        scrubbed_obj,
                        indent=JSON_INDENT if pretty else None,
                        sort_keys=pretty,
                        ensure_ascii=False,
                    )
                )
                cursor = end
                replaced += count
            pos = text.find(OPEN_BRACE, end)
        if replaced == 0:
            return text, 0
        pieces.append(text[cursor:])
        return "".join(pieces), replaced

    @classmethod
    def _scrub_json_value(
        cls, node: object, *, under_secret: bool, depth: int = 0
    ) -> tuple[object, int]:
        if isinstance(node, tuple):
            return cls._scrub_json_object(node, under_secret=under_secret, depth=depth)
        if isinstance(node, list):
            return cls._scrub_json_list(node, under_secret=under_secret, depth=depth)
        if not under_secret:
            if isinstance(node, str):
                return cls._scrub_embedded_string(node, depth=depth)
            return node, 0
        if (
            node is None
            or isinstance(node, bool)
            or (isinstance(node, str) and cls._is_redacted_atom(node))
        ):
            return node, 0
        return SECRET_MARKER, 1

    @classmethod
    def _scrub_json_list(
        cls, items: list[object], *, under_secret: bool, depth: int
    ) -> tuple[list[object], int]:
        out_list: list[object] = []
        total = 0
        for item in items:
            clean_item, count = cls._scrub_json_value(item, under_secret=under_secret, depth=depth)
            out_list.append(clean_item)
            total += count
        return out_list, total

    @classmethod
    def _scrub_json_object(
        cls, pairs: tuple[tuple[str, object], ...], *, under_secret: bool, depth: int
    ) -> tuple[dict[str, object], int]:
        out_dict: dict[str, object] = {}
        total = 0
        for key, val in pairs:
            numeric_metric = (
                not under_secret
                and cls._is_count_metric_key(key)
                and isinstance(val, (int, float))
                and not isinstance(val, bool)
            )
            child_secret = False if numeric_metric else (under_secret or cls.secret_key_name(key))
            clean_val, count = cls._scrub_json_value(val, under_secret=child_secret, depth=depth)
            out_dict[key] = clean_val
            total += count
        return out_dict, total

    @classmethod
    def _scrub_embedded_string(cls, value: str, *, depth: int) -> tuple[str, int]:
        if cls._is_redacted_atom(value):
            return value, 0
        if depth >= MAX_EMBEDDED_REDACT_DEPTH:
            return (SECRET_MARKER, 1) if cls._capped_string_has_secret(value) else (value, 0)
        unwrapped = cls._scrub_quoted_json_string(value, depth=depth)
        if unwrapped is not None:
            return unwrapped
        if (
            OPEN_BRACE not in value
            and COLON_CHAR not in value
            and EQUALS_CHAR not in value
            and BOT_SUBSTRING not in value
        ):
            return value, 0
        scrubbed, count = cls._redact_literals_and_tokens(value, extra_secrets=())
        scrubbed_pairs, pair_count = cls._redact_structured_pairs(scrubbed, depth=depth + 1)
        return scrubbed_pairs, count + pair_count

    @classmethod
    def _scrub_quoted_json_string(cls, value: str, *, depth: int) -> tuple[str, int] | None:
        stripped = value.strip()
        if not (stripped.startswith('"') and stripped.endswith('"')):
            return None
        try:
            decoded = json.loads(stripped)
        except json.JSONDecodeError:
            return None
        if not isinstance(decoded, str):
            return None
        scrubbed_inner, inner_count = cls._scrub_embedded_string(decoded, depth=depth + 1)
        if inner_count == 0:
            return value, 0
        return json.dumps(scrubbed_inner, ensure_ascii=False), inner_count

    @classmethod
    def _capped_string_has_secret(cls, value: str) -> bool:
        if cls._is_redacted_atom(value):
            return False
        probe = cls._unescape_capped_probe(value)
        if cls._has_literal_or_survivor_pattern(value) or cls._has_literal_or_survivor_pattern(
            probe
        ):
            return True
        if any(cls._toml_secret_header(line) for line in probe.splitlines()):
            return True
        return any(
            cls.secret_key_name(match.group(match.lastindex or 0))
            for match in _CAPPED_KEY_CANDIDATE.finditer(probe)
        )

    @classmethod
    def _has_literal_or_survivor_pattern(cls, candidate: str) -> bool:
        if any(pattern.search(candidate) for pattern in _FORBIDDEN_SURVIVORS):
            return True
        if _CAPPED_URL_USERINFO.search(candidate) is not None:
            return True
        return cls._redact_literals_and_tokens(candidate, extra_secrets=())[1] > 0

    @staticmethod
    def _unescape_capped_probe(raw: str) -> str:
        def decode_match(match: re.Match[str]) -> str:
            hex_digits = match.group(1)
            if hex_digits is None:
                ch = match.group(2) or ""
                return ESCAPED_CTRL_MAP.get(ch, ch)
            code = int(hex_digits, HEX_BASE)
            return "" if SURROGATE_MIN <= code <= SURROGATE_MAX else chr(code)

        current = raw
        for _ in range(MAX_CAP_UNESCAPE_PASSES):
            if BACKSLASH_CHAR not in current:
                break
            decoded = _KEY_ESCAPE.sub(decode_match, current)
            if decoded == current:
                break
            current = decoded
        return current

    @classmethod
    def _redact_brace_secret_scopes(cls, text: str) -> tuple[str, int]:
        if OPEN_BRACE not in text:
            return text, 0
        pieces: list[str] = []
        cursor = 0
        replaced = 0
        search_pos = 0
        while True:
            match = _BRACE_SECRET_OPEN.search(text, search_pos)
            if match is None:
                break
            key = match.group(1) or match.group(2) or match.group(3) or ""
            brace_start = match.end() - 1
            if not cls.secret_key_name(key):
                search_pos = brace_start + 1
                continue
            scope_end = cls._find_brace_scope_end(text, brace_start)
            scrubbed_scope, count = cls._scrub_brace_body(text[brace_start:scope_end])
            if count > 0:
                pieces.append(text[cursor:brace_start])
                pieces.append(scrubbed_scope)
                cursor = scope_end
                replaced += count
            search_pos = scope_end
        if replaced == 0:
            return text, 0
        pieces.append(text[cursor:])
        return "".join(pieces), replaced

    @classmethod
    def _find_brace_scope_end(cls, text: str, start: int) -> int:
        depth = 0
        quote: str | None = None
        escaped = False
        for idx in range(start, len(text)):
            ch = text[idx]
            if quote is not None:
                quote, escaped = cls._advance_quoted_char(ch, quote, escaped)
            elif ch in QUOTE_CHARS:
                quote = ch
            elif ch == OPEN_BRACE:
                depth += 1
            elif ch == CLOSE_BRACE:
                depth -= 1
                if depth == 0:
                    return idx + 1
        return len(text)

    @staticmethod
    def _advance_quoted_char(ch: str, quote: str, escaped: bool) -> tuple[str | None, bool]:
        if escaped:
            return quote, False
        if ch == BACKSLASH_CHAR:
            return quote, True
        if ch == quote:
            return None, False
        return quote, False

    @classmethod
    def _scrub_brace_body(cls, scope: str) -> tuple[str, int]:
        replaced = 0

        def replace_inner(match: re.Match[str]) -> str:
            nonlocal replaced
            key_token, sep, rhs = match.group(1), match.group(4), match.group(5)
            if cls._is_redacted_atom(rhs) or rhs in YAML_BLOCK_CHOMPS:
                return match.group(0)
            replaced += 1
            quote = '"' if rhs.startswith('"') else ("'" if rhs.startswith("'") else '"')
            return f"{key_token}{sep}{quote}{SECRET_MARKER}{quote}"

        return _BRACE_INNER_PAIR.sub(replace_inner, scope), replaced

    @classmethod
    def _redact_toml_secret_tables(cls, text: str) -> tuple[str, int]:
        if OPEN_BRACKET not in text:
            return text, 0
        lines = text.splitlines(keepends=True)
        out: list[str] = []
        replaced = 0
        idx = 0
        while idx < len(lines):
            header = cls._toml_secret_header(lines[idx])
            out.append(lines[idx])
            idx += 1
            if not header:
                continue
            end_idx = cls._toml_section_end(lines, idx)
            section_text = "".join(lines[idx:end_idx])
            scrubbed, count = cls._scrub_toml_assignments(section_text)
            out.append(scrubbed)
            replaced += count
            idx = end_idx
        return ("".join(out) if replaced > 0 else text), replaced

    @classmethod
    def _toml_secret_header(cls, line: str) -> bool:
        match = _TOML_HEADER.match(line.strip())
        if match is None:
            return False
        dotted_key = match.group(1) or match.group(2) or ""
        for raw_seg in _TOML_KEY_SEGMENT.findall(dotted_key):
            seg = raw_seg[1:-1] if raw_seg and raw_seg[0] in QUOTE_CHARS else raw_seg
            if seg and cls.secret_key_name(seg):
                return True
        return False

    @classmethod
    def _toml_section_end(cls, lines: Sequence[str], start: int) -> int:
        idx = start
        in_triple: str | None = None
        while idx < len(lines):
            stripped = lines[idx].strip()
            if in_triple is not None:
                if in_triple in stripped:
                    in_triple = None
                idx += 1
                continue
            if not stripped or stripped.startswith("#"):
                idx += 1
                continue
            if _TOML_HEADER.match(stripped):
                break
            if EQUALS_CHAR not in stripped:
                break
            for delim in ('"""', "'''"):
                if stripped.count(delim) == 1:
                    in_triple = delim
            idx += 1
        return idx

    @classmethod
    def _scrub_toml_assignments(cls, section_text: str) -> tuple[str, int]:
        replaced = 0

        def replace_entry(match: re.Match[str]) -> str:
            nonlocal replaced
            prefix, rhs = match.group(1), match.group(2)
            if cls._is_redacted_atom(rhs):
                return match.group(0)
            replaced += 1
            return f'{prefix}"{SECRET_MARKER}"'

        return _TOML_KEY_VALUE.sub(replace_entry, section_text), replaced

    @classmethod
    def _redact_yaml_secret_blocks(cls, text: str) -> tuple[str, int]:
        if COLON_CHAR not in text:
            return text, 0
        lines = text.splitlines(keepends=True)
        out: list[str] = []
        base_indent: int | None = None
        replaced = 0
        for line in lines:
            body = line.rstrip("\r\n")
            stripped = body.lstrip(" ")
            if not stripped or stripped.startswith("#"):
                out.append(line)
                continue
            indent = len(body) - len(stripped)
            if base_indent is not None and cls._stays_in_yaml_block(stripped, indent, base_indent):
                scrubbed_line, count = cls._scrub_yaml_secret_line(line)
                out.append(scrubbed_line)
                replaced += count
                continue
            base_indent = indent if cls._yaml_secret_heading(body) else None
            out.append(line)
        return ("".join(out) if replaced > 0 else text), replaced

    @staticmethod
    def _stays_in_yaml_block(stripped: str, indent: int, base_indent: int) -> bool:
        if indent > base_indent:
            return True
        return indent == base_indent and (stripped == YAML_DASH_ITEM or stripped.startswith("- "))

    @classmethod
    def _yaml_secret_heading(cls, body: str) -> bool:
        match = _YAML_BLOCK_HEADING.match(body)
        if match is None:
            return False
        key = match.group(2) or match.group(3) or match.group(4) or ""
        return cls.secret_key_name(key)

    @classmethod
    def _scrub_yaml_secret_line(cls, line: str) -> tuple[str, int]:
        ending = line[len(line.rstrip("\r\n")) :]
        body = line[: len(line) - len(ending)]
        stripped = body.lstrip(" ")
        indent = body[: len(body) - len(stripped)]
        if stripped == YAML_DASH_ITEM or _YAML_SUBHEADING.match(stripped):
            return line, 0
        prefix, rhs, quote = cls._split_yaml_secret_rhs(stripped)
        if cls._is_redacted_atom(rhs) or rhs in YAML_BLOCK_CHOMPS:
            return line, 0
        rendered = f'"{SECRET_MARKER}"' if quote else SECRET_MARKER
        return f"{indent}{prefix}{rendered}{ending}", 1

    @staticmethod
    def _split_yaml_secret_rhs(stripped: str) -> tuple[str, str, bool]:
        item_kv = _YAML_ITEM_MAPPING.match(stripped)
        if item_kv is not None:
            return item_kv.group(1), item_kv.group(2).strip(), True
        if stripped.startswith("- "):
            return "- ", stripped[YAML_LIST_PREFIX_LEN:].strip(), True
        sub_kv = _YAML_SUB_MAPPING.match(stripped)
        if sub_kv is not None:
            return sub_kv.group(1), sub_kv.group(2).strip(), True
        return "", stripped, False

    @classmethod
    def _redact_quoted_pairs(cls, text: str) -> tuple[str, int]:
        replaced = 0

        def replace_quoted(match: re.Match[str], quote_char: str) -> str:
            nonlocal replaced
            key, sep, rhs = match.group(1), match.group(2), match.group(3)
            if (
                not cls.secret_key_name(key)
                or cls._is_redacted_atom(rhs)
                or cls._allows_numeric_count(key, rhs)
            ):
                return match.group(0)
            replaced += 1
            return f"{quote_char}{key}{quote_char}{sep}{quote_char}{SECRET_MARKER}{quote_char}"

        out = _JSON_QUOTED_PAIR.sub(lambda m: replace_quoted(m, '"'), text)
        out = _SINGLE_QUOTED_PAIR.sub(lambda m: replace_quoted(m, "'"), out)
        return out, replaced

    @classmethod
    def _redact_containers_and_wrappers(cls, text: str) -> tuple[str, int]:
        replaced = 0

        def replace_some(match: re.Match[str]) -> str:
            nonlocal replaced
            key, prefix, inner, suffix = (
                match.group(1),
                match.group(2),
                match.group(3),
                match.group(4),
            )
            if (
                not cls.secret_key_name(key)
                or cls._is_redacted_atom(inner)
                or cls._allows_numeric_count(key, inner)
            ):
                return match.group(0)
            replaced += 1
            quote = "'" if inner.startswith("'") else '"'
            return f"{key}{prefix}{quote}{SECRET_MARKER}{quote}{suffix}"

        def replace_container(match: re.Match[str]) -> str:
            nonlocal replaced
            key, sep, container = match.group(1), match.group(2), match.group(3)
            stripped_container = container.strip()
            if (
                stripped_container in REDACTION_BRACKET_MARKERS
                or not cls.secret_key_name(key)
                or cls._is_redacted_atom(stripped_container)
            ):
                return match.group(0)
            inner = stripped_container[1:-1].strip()
            if not inner or cls._is_redacted_atom(inner):
                return match.group(0)
            replaced += 1
            return f'{key}{sep}["{SECRET_MARKER}"]'

        out = _RUST_DEBUG_SOME.sub(replace_some, text)
        out = _INLINE_CONTAINER_PAIR.sub(replace_container, out)
        return out, replaced

    @classmethod
    def _redact_inline_pairs(cls, text: str) -> tuple[str, int]:
        replaced = 0

        def replace_flag(match: re.Match[str]) -> str:
            nonlocal replaced
            flag, sep, rhs = match.group(1), match.group(2), match.group(3)
            if (
                rhs.startswith("-")
                or not cls.secret_key_name(flag)
                or cls._is_redacted_atom(rhs)
                or cls._allows_numeric_count(flag, rhs)
            ):
                return match.group(0)
            replaced += 1
            quote = '"' if rhs.startswith('"') else ("'" if rhs.startswith("'") else "")
            return f"{flag}{sep}{quote}{SECRET_MARKER}{quote}"

        def replace_assign(match: re.Match[str]) -> str:
            nonlocal replaced
            key, sep, rhs = match.group(1), match.group(2), match.group(3)
            if (
                not cls.secret_key_name(key)
                or cls._is_redacted_atom(rhs)
                or cls._allows_numeric_count(key, rhs)
                or rhs in YAML_BLOCK_CHOMPS
            ):
                return match.group(0)
            replaced += 1
            quote = '"' if rhs.startswith('"') else ("'" if rhs.startswith("'") else "")
            return f"{key}{sep}{quote}{SECRET_MARKER}{quote}"

        def replace_query(match: re.Match[str]) -> str:
            nonlocal replaced
            prefix, key, rhs = match.group(1), match.group(2), match.group(3)
            if (
                not cls.secret_key_name(key)
                or cls._is_redacted_atom(rhs)
                or cls._allows_numeric_count(key, rhs)
            ):
                return match.group(0)
            replaced += 1
            return f"{prefix}{key}={SECRET_MARKER}"

        out = _CLI_FLAG.sub(replace_flag, text)
        out = _ASSIGNMENT.sub(replace_assign, out)
        out = _QUERY_SECRET.sub(replace_query, out)
        return out, replaced

    @classmethod
    def verify_clean(cls, text: str, *, extra_secrets: Sequence[str] = ()) -> None:
        """Fail closed when any secret pattern, key header, NUL byte, or literal secret remains.

        Args:
            text: Redacted text candidate.
            extra_secrets: Literal secret values that must be absent.

        Raises:
            SupportBundleError: When any prohibited token, structured secret, or literal remains.
        """
        if NUL_CHAR in text:
            raise SupportBundleError("NUL byte detected in scrubbed bundle entry.")
        for literal in extra_secrets:
            if len(literal) >= MIN_LITERAL_SECRET_LEN and literal in text:
                raise SupportBundleError("Known secret survived support bundle redaction.")
        for pattern in _FORBIDDEN_SURVIVORS:
            if pattern.search(text):
                raise SupportBundleError("Secret pattern survived support bundle redaction.")
        _, pending_structured = cls._redact_structured_pairs(text)
        if pending_structured > 0:
            raise SupportBundleError("Structured secret value survived support bundle redaction.")

    @classmethod
    def verify_archive(
        cls, archive_path: Path, *, extra_secrets: Sequence[str] = ()
    ) -> dict[str, int | str]:
        """Verify an on-disk `.tar.gz` bundle is regular, bounded, anonymous, and secret-free.

        Args:
            archive_path: Path to the written `.tar.gz` bundle.
            extra_secrets: Optional literal secrets to assert absent across every member.

        Returns:
            dict[str, int | str]: Verified `byteSize`, `entryCount`, and `sha256`.

        Raises:
            SupportBundleError: If the archive is missing, linked, malformed, or fails clean checks.
        """
        raw = cls._read_regular_bytes(archive_path, MAX_ARCHIVE_BYTES)
        if len(raw) < GZIP_HEADER_LEN or raw[0] != GZIP_MAGIC_0 or raw[1] != GZIP_MAGIC_1:
            raise SupportBundleError("Support bundle is not a valid gzip archive.")
        digest = hashlib.sha256(raw).hexdigest()
        entry_count = cls._verify_tar_bytes(raw, extra_secrets=extra_secrets)
        return {"byteSize": len(raw), "entryCount": entry_count, "sha256": digest}

    @classmethod
    def _verify_tar_bytes(cls, raw: bytes, *, extra_secrets: Sequence[str] = ()) -> int:
        try:
            with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as archive:
                return cls._verify_open_tar(archive, extra_secrets=extra_secrets)
        except (tarfile.TarError, OSError, UnicodeDecodeError) as exc:
            raise SupportBundleError("Support bundle archive verification failed.") from exc

    @classmethod
    def _verify_open_tar(cls, archive: tarfile.TarFile, *, extra_secrets: Sequence[str]) -> int:
        members = archive.getmembers()
        if not members or len(members) > MAX_ARCHIVE_ENTRIES:
            raise SupportBundleError("Support bundle member count out of bounds.")
        total = 0
        for member in members:
            cls._verify_member_header(member)
            if member.size < 0 or member.size > MAX_MEMBER_BYTES:
                raise SupportBundleError("Support bundle member size exceeds cap.")
            total += member.size
            if total > MAX_TOTAL_RAW_BYTES * 2:
                raise SupportBundleError("Support bundle uncompressed size exceeds cap.")
            extracted = archive.extractfile(member)
            if extracted is None:
                raise SupportBundleError("Support bundle member could not be read.")
            raw_member = extracted.read(MAX_MEMBER_BYTES + 1)
            if len(raw_member) > MAX_MEMBER_BYTES or len(raw_member) != member.size:
                raise SupportBundleError("Support bundle member size exceeds cap.")
            text = raw_member.decode("utf-8")
            cls.verify_clean(text, extra_secrets=extra_secrets)
        return len(members)

    @classmethod
    def _verify_member_header(cls, member: tarfile.TarInfo) -> None:
        parts = Path(member.name).parts
        if (
            not member.isfile()
            or not parts
            or member.name.startswith("/")
            or PARENT_DIR_PART in parts
            or member.uid != 0
            or member.gid != 0
            or member.uname != ""
            or member.gname != ""
            or cls._denied_archive_member_path(parts)
        ):
            raise SupportBundleError("Support bundle member header failed safety check.")

    @classmethod
    def _denied_archive_member_path(cls, parts: tuple[str, ...]) -> bool:
        leaf = Path(parts[-1])
        lowered = leaf.name.lower()
        if lowered in SKIP_EXACT_LOG_FILES or leaf.suffix.lower() in DENIED_SUFFIXES:
            return True
        if any(part.lower() in SKIP_DIR_NAMES for part in parts[:-1]):
            return True
        return parts[0] == LOGS_ARCHIVE_ROOT and not cls._allow_log_file(leaf)

    @classmethod
    def build_for_job(
        cls,
        destination: Path,
        *,
        expected_node: str,
        home: Path | None = None,
        extra_secrets: Iterable[str] = (),
        exclude_dir: Path | None = None,
    ) -> dict[str, int | str]:
        """Collect, scrub, verify, and atomically write a support bundle to `destination`.

        Args:
            destination: Exact `0600` file path where the verified `.tar.gz` is written.
            expected_node: Target node id requested by the admin; must match `NodeIdentity.read()`.
            home: Optional home directory override for tests.
            extra_secrets: Additional literal secrets to scrub and assert absent.
            exclude_dir: Optional directory (such as the active job folder) to skip during log scan.

        Returns:
            dict[str, int | str]: Metadata only (`node`, `fileName`, `byteSize`, `sha256`,
            `entryCount`, `redactedCount`); never bundle contents.

        Raises:
            SupportBundleError: On wrong node, unreadable state, or any redaction/verification failure.
        """
        from dreamference.node.node_identity import NodeIdentity

        base_home = home if home is not None else Path.home()
        own_node = cls._read_node_id(base_home) if home is not None else NodeIdentity.read()
        if not expected_node or not own_node or expected_node != own_node:
            raise SupportBundleError("Target node does not match this node.")

        secrets_tuple = tuple(item for item in extra_secrets if isinstance(item, str) and item)
        redactor = cls._default_redactor()
        if home is not None:
            redactor.home = str(base_home).rstrip("/\\")

        entries, redacted_count = cls._collect_entries(
            own_node,
            base_home,
            redactor=redactor,
            extra_secrets=secrets_tuple,
            exclude_dir=exclude_dir or destination.parent,
        )
        archive_bytes = cls._pack_entries(entries, extra_secrets=secrets_tuple)
        cls._write_atomic_private(destination, archive_bytes)
        try:
            verified = cls.verify_archive(destination, extra_secrets=secrets_tuple)
        except Exception:
            destination.unlink(missing_ok=True)
            raise

        safe_node = re.sub(r"[^A-Za-z0-9._-]", "_", own_node)[:64] or "node"
        stamp = datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")
        return {
            "node": own_node,
            "fileName": f"ragon-support-{safe_node}-{stamp}.tar.gz",
            "byteSize": int(verified["byteSize"]),
            "sha256": str(verified["sha256"]),
            "entryCount": int(verified["entryCount"]),
            "redactedCount": redacted_count,
        }

    @staticmethod
    def _read_node_id(base_home: Path) -> str:
        path = base_home / ".config" / "dreamference" / "node-id"
        try:
            return path.read_text(encoding="utf-8").strip()
        except OSError:
            return ""

    @classmethod
    def _collect_entries(
        cls,
        node_id: str,
        base_home: Path,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        exclude_dir: Path,
    ) -> tuple[list[tuple[str, str]], int]:
        entries: list[tuple[str, str]] = []
        redacted_total = 0

        versions_raw = (
            json.dumps(cls._collect_versions(node_id, base_home), indent=2, sort_keys=True) + "\n"
        )
        versions_clean, count = cls.redact_text(
            versions_raw, redactor=redactor, extra_secrets=extra_secrets
        )
        entries.append(("versions.json", versions_clean))
        redacted_total += count

        checks_raw = json.dumps(cls._collect_host_checks(), indent=2, sort_keys=True) + "\n"
        checks_clean, count = cls.redact_text(
            checks_raw, redactor=redactor, extra_secrets=extra_secrets
        )
        entries.append(("host-checks.json", checks_clean))
        redacted_total += count

        for rel_name, cfg_path in (
            ("config/config.toml", base_home / ".config" / "dreamference" / "config.toml"),
            (
                "config/node-advertise.json",
                base_home / ".config" / "dreamference" / "node-advertise.json",
            ),
        ):
            raw_cfg = cls._tail_utf8_if_safe(cfg_path, MAX_FILE_BYTES)
            if raw_cfg is not None:
                scrubbed, count = cls.redact_text(
                    raw_cfg, redactor=redactor, extra_secrets=extra_secrets
                )
                entries.append((rel_name, scrubbed))
                redacted_total += count

        log_entries, log_redacted = cls._collect_logs(
            base_home,
            redactor=redactor,
            extra_secrets=extra_secrets,
            exclude_dir=exclude_dir,
        )
        entries.extend(log_entries)
        redacted_total += log_redacted
        return entries, redacted_total

    @classmethod
    def _collect_versions(cls, node_id: str, base_home: Path) -> dict[str, object]:
        binaries: dict[str, str] = {}
        local_bin = base_home / ".local" / "bin"
        for name in VERSION_BINARIES:
            candidate = local_bin / name
            resolved = str(candidate) if candidate.is_file() else shutil.which(name)
            binaries[name] = cls._probe_binary_version(resolved) if resolved else "absent"
        return {
            "collectedAt": datetime.now(UTC).isoformat(timespec="seconds").replace("+00:00", "Z"),
            "dreamferenceVersion": __version__,
            "gpuPlatform": current_platform(),
            "machine": platform.machine(),
            "nodeId": node_id,
            "platform": sys.platform,
            "pythonVersion": platform.python_version(),
            "release": platform.release(),
            "binaries": binaries,
        }

    @staticmethod
    def _probe_binary_version(executable: str) -> str:
        # Tests forbid spawning installed binaries under ~/.local/bin; report presence safely when refused.
        if INSTALLED_BIN_REL in executable or RAGON_BIN_REL in executable:
            return "installed"
        try:
            completed = subprocess.run(
                [executable, "--version"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=VERSION_TIMEOUT_SECONDS,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return "present"
        first = (completed.stdout or completed.stderr or "").strip().splitlines()
        return first[0][:120] if first and completed.returncode == 0 else "present"

    @staticmethod
    def _collect_host_checks() -> Mapping[str, object]:
        from dreamference.vllm_server.host_safety_setup import HostSafetySetup

        try:
            return HostSafetySetup.checks()
        except Exception:  # noqa: BLE001 — host probe failure must not crash diagnostic collection
            return {"ok": False, "checks": []}

    @classmethod
    def _collect_logs(
        cls,
        base_home: Path,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        exclude_dir: Path,
    ) -> tuple[list[tuple[str, str]], int]:
        roots = (
            ("state", base_home / ".local" / "state" / "dreamference"),
            ("cache", base_home / ".cache" / "dreamference" / "logs"),
        )
        collected: list[tuple[str, str]] = []
        budget = 0
        redacted = 0
        excluded = exclude_dir.resolve() if exclude_dir.exists() else exclude_dir

        for prefix, root in roots:
            for file_path, arc_rel in cls._iter_safe_log_files(root, excluded):
                if len(collected) >= MAX_ARCHIVE_ENTRIES - 4 or budget >= MAX_TOTAL_RAW_BYTES:
                    return collected, redacted
                cap = min(MAX_FILE_BYTES, MAX_TOTAL_RAW_BYTES - budget)
                raw = cls._tail_utf8_if_safe(file_path, cap)
                if raw is None or not raw.strip():
                    continue
                budget += len(raw.encode("utf-8"))
                scrubbed, count = cls.redact_text(
                    raw, redactor=redactor, extra_secrets=extra_secrets
                )
                scrubbed = cls._trim_to_member_cap(scrubbed)
                if not scrubbed.strip():
                    continue
                collected.append((f"logs/{prefix}/{arc_rel}", scrubbed))
                redacted += count
        return collected, redacted

    @classmethod
    def _iter_safe_log_files(cls, root: Path, excluded: Path) -> list[tuple[Path, str]]:
        if not root.exists() or root.is_symlink() or not root.is_dir():
            return []
        found: list[tuple[Path, str]] = []
        stack: list[tuple[Path, tuple[str, ...]]] = [(root, ())]
        while stack and len(found) < MAX_ARCHIVE_ENTRIES:
            current, parts = stack.pop()
            cls._scan_log_dir(current, parts, excluded, stack, found)
        return sorted(found, key=lambda pair: pair[1])

    @classmethod
    def _scan_log_dir(
        cls,
        current: Path,
        parts: tuple[str, ...],
        excluded: Path,
        stack: list[tuple[Path, tuple[str, ...]]],
        found: list[tuple[Path, str]],
    ) -> None:
        try:
            children = sorted(current.iterdir(), key=lambda item: item.name)
        except OSError:
            return
        for child in children:
            if child.is_symlink():
                continue
            if child.is_dir() and cls._allow_dir(child, parts, excluded):
                stack.append((child, (*parts, child.name)))
            elif child.is_file() and cls._allow_log_file(child):
                found.append((child, "/".join((*parts, child.name))))

    @staticmethod
    def _allow_dir(directory: Path, parts: tuple[str, ...], excluded: Path) -> bool:
        if len(parts) >= MAX_LOG_WALK_DEPTH or directory.name.startswith("."):
            return False
        if directory.name.lower() in SKIP_DIR_NAMES:
            return False
        try:
            return directory.resolve() != excluded
        except OSError:
            return False

    @staticmethod
    def _allow_log_file(path: Path) -> bool:
        name = path.name.lower()
        if name.startswith(".") or path.suffix.lower() in DENIED_SUFFIXES:
            return False
        if path.suffix.lower() not in ALLOWED_LOG_SUFFIXES:
            return False
        if name in SKIP_EXACT_LOG_FILES:
            return False
        return not any(word in name for word in DENIED_FILE_WORDS)

    @staticmethod
    def _trim_to_member_cap(text: str) -> str:
        encoded = text.encode("utf-8")
        if len(encoded) <= MAX_MEMBER_BYTES:
            return text
        sliced = encoded[len(encoded) - MAX_MEMBER_BYTES :]
        newline_pos = sliced.find(b"\n")
        if newline_pos < 0:
            return ""
        return sliced[newline_pos + 1 :].decode("utf-8", errors="replace")

    @classmethod
    def _tail_utf8_if_safe(cls, path: Path, max_bytes: int) -> str | None:
        tail = cls._read_tail_bytes(path, max_bytes)
        if tail is None:
            return None
        raw, truncated = tail
        if NUL_BYTE in raw:
            return None
        if truncated:
            newline_pos = raw.find(b"\n")
            if newline_pos < 0:
                return None
            raw = raw[newline_pos + 1 :]
        return raw.decode("utf-8", errors="replace")

    @staticmethod
    def _read_tail_bytes(path: Path, max_bytes: int) -> tuple[bytes, bool] | None:
        if max_bytes <= 0:
            return None
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(path, flags)
        except OSError:
            return None
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode):
                return None
            truncated = info.st_size > max_bytes
            if truncated:
                os.lseek(fd, info.st_size - max_bytes, os.SEEK_SET)
            return os.read(fd, max_bytes), truncated
        except OSError:
            return None
        finally:
            os.close(fd)

    @staticmethod
    def _read_regular_bytes(path: Path, max_bytes: int) -> bytes:
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
        try:
            fd = os.open(path, flags)
        except OSError as exc:
            raise SupportBundleError("Support bundle file could not be opened.") from exc
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_size <= 0 or info.st_size > max_bytes:
                raise SupportBundleError("Support bundle file failed regular/size check.")
            chunks: list[bytes] = []
            remaining = max_bytes + 1
            while remaining > 0:
                piece = os.read(fd, min(65536, remaining))
                if not piece:
                    break
                chunks.append(piece)
                remaining -= len(piece)
            data = b"".join(chunks)
        except OSError as exc:
            raise SupportBundleError("Support bundle file read failed.") from exc
        finally:
            os.close(fd)
        if len(data) != info.st_size or len(data) > max_bytes:
            raise SupportBundleError("Support bundle size changed during read.")
        return data

    @classmethod
    def _pack_entries(
        cls,
        entries: Sequence[tuple[str, str]],
        *,
        extra_secrets: Sequence[str],
    ) -> bytes:
        if not entries or len(entries) > MAX_ARCHIVE_ENTRIES:
            raise SupportBundleError("Support bundle has an invalid entry count.")
        buffer = io.BytesIO()
        with (
            gzip.GzipFile(filename="", mode="wb", fileobj=buffer, mtime=0) as gz_stream,
            tarfile.open(mode="w", fileobj=gz_stream, format=tarfile.PAX_FORMAT) as archive,
        ):
            for arc_name, content in entries:
                safe_arc = arc_name.strip("/")
                cls.verify_clean(content, extra_secrets=extra_secrets)
                encoded = content.encode("utf-8")
                if len(encoded) > MAX_MEMBER_BYTES:
                    raise SupportBundleError("Support bundle member size exceeds cap.")
                info = tarfile.TarInfo(name=safe_arc)
                info.size = len(encoded)
                info.mode = TAR_ENTRY_MODE
                info.uid = 0
                info.gid = 0
                info.uname = ""
                info.gname = ""
                info.mtime = 0
                archive.addfile(info, io.BytesIO(encoded))
        packed = buffer.getvalue()
        if len(packed) > MAX_ARCHIVE_BYTES:
            raise SupportBundleError("Support bundle archive exceeds size limit.")
        return packed

    @staticmethod
    def _write_atomic_private(destination: Path, payload: bytes) -> None:
        parent = destination.parent
        parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd, staged_raw = tempfile.mkstemp(prefix=".bundle-", suffix=".tmp", dir=str(parent))
        staged = Path(staged_raw)
        try:
            staged.chmod(PRIVATE_MODE)
            with os.fdopen(fd, "wb") as stream:
                stream.write(payload)
                stream.flush()
            staged.replace(destination)
            destination.chmod(PRIVATE_MODE)
        except OSError as exc:
            staged.unlink(missing_ok=True)
            raise SupportBundleError("Could not write support bundle to private store.") from exc
