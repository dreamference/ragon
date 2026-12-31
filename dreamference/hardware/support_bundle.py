"""Support bundle collector, structural/line redactor, and archive verifier (Admin row A44, RQ-22.2).

Packs target-node versions, host checks, structurally scrubbed TOML/JSON configuration, and bounded
diagnostic logs into one private `.tar.gz` file on disk for download-only delivery, scrubbing
secrets, tokens, keys, PEM/SSH blocks, password hashes, credentials, and machine identities, and
failing closed when any prohibited marker or unredacted structured value survives.
"""

from __future__ import annotations

import contextlib
import gzip
import hashlib
import io
import json
import math
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from datetime import UTC, date, datetime, time
from pathlib import Path
from typing import TYPE_CHECKING, Final

from dreamference import __version__, toml_reader
from dreamference.hardware.gpu_platform import current_platform
from dreamference.hardware.support_bundle_error import SupportBundleError
from dreamference.link_or_copy import is_link

if TYPE_CHECKING:
    from dreamference.config.log_redactor import LogRedactor

SECRET_MARKER: Final[str] = "[secret]"
KEY_REDACTED: Final[str] = "[key]"
NUL_CHAR: Final[str] = "\x00"
NUL_BYTE: Final[bytes] = b"\x00"
NEWLINE_CHAR: Final[str] = "\n"
BACKSLASH_CHAR: Final[str] = "\\"
OPEN_BRACE: Final[str] = "{"
CLOSE_BRACE: Final[str] = "}"
OPEN_BRACKET: Final[str] = "["
CLOSE_BRACKET: Final[str] = "]"
OPEN_PAREN: Final[str] = "("
CLOSE_PAREN: Final[str] = ")"
EQUALS_CHAR: Final[str] = "="
COLON_CHAR: Final[str] = ":"
DEL_CHAR: Final[str] = "\x7f"
DEL_ESCAPE: Final[str] = "\\u007f"
YAML_DASH_ITEM: Final[str] = "-"
LOGS_ARCHIVE_ROOT: Final[str] = "logs"
JSON_SUFFIX: Final[str] = ".json"
TOML_SUFFIX: Final[str] = ".toml"
PARENT_DIR_PART: Final[str] = ".."
INSTALLED_BIN_REL: Final[str] = ".local/bin"
RAGON_BIN_REL: Final[str] = "dreamference/ragon/bin"

MAX_EMBEDDED_REDACT_DEPTH: Final[int] = 3
MAX_CAP_UNESCAPE_PASSES: Final[int] = 6
MIN_LITERAL_SECRET_LEN: Final[int] = 4
MAX_LOG_WALK_DEPTH: Final[int] = 3
PRIVATE_MODE: Final[int] = 0o600
TAR_ENTRY_MODE: Final[int] = 0o600
MAX_FILE_BYTES: Final[int] = 256 * 1024
MAX_MEMBER_BYTES: Final[int] = MAX_FILE_BYTES
MAX_TOTAL_RAW_BYTES: Final[int] = 4 * 1024 * 1024
MAX_ARCHIVE_BYTES: Final[int] = 16 * 1024 * 1024
MAX_ARCHIVE_ENTRIES: Final[int] = 128
RESERVED_HEADER_ENTRIES: Final[int] = 4
# The texts of a user's turns (ragon-rs/log/src/content_debug.rs), which only that user adds, by name.
CONTENT_DEBUG_DIR: Final[str] = "content-debug"
CONTENT_RECORD_RE: Final[re.Pattern[str]] = re.compile(r"[0-9]{13}-[0-9a-f]{8}")
CONTENT_RECORDS_ARCHIVE_ROOT: Final[str] = "debug-records"
MAX_CONTENT_RECORDS: Final[int] = 8
READ_CHUNK_BYTES: Final[int] = 65536
VERSION_TIMEOUT_SECONDS: Final[int] = 5
MAX_VERSION_LINE_CHARS: Final[int] = 120
SAFE_NODE_MAX_CHARS: Final[int] = 64
GZIP_HEADER_LEN: Final[int] = 2
GZIP_MAGIC_0: Final[int] = 0x1F
GZIP_MAGIC_1: Final[int] = 0x8B
JSON_INDENT: Final[int] = 2
HEX_BASE: Final[int] = 16
SURROGATE_MIN: Final[int] = 0xD800
SURROGATE_MAX: Final[int] = 0xDFFF
IN_USE_SUFFIX_LEN: Final[int] = 2
YAML_LIST_PREFIX_LEN: Final[int] = 2
TRIPLE_QUOTE_LEN: Final[int] = 3

IN_USE_SUFFIX: Final[tuple[str, str]] = ("in", "use")
QUOTE_CHARS: Final[frozenset[str]] = frozenset({'"', "'"})
TRIPLE_QUOTES: Final[tuple[str, str]] = ('"""', "'''")
OPEN_DELIMS: Final[frozenset[str]] = frozenset({OPEN_BRACKET, OPEN_BRACE, OPEN_PAREN})
CLOSE_DELIMS: Final[frozenset[str]] = frozenset({CLOSE_BRACKET, CLOSE_BRACE, CLOSE_PAREN})
TRAILING_CLOSERS: Final[str] = " \t\r\n,;)}]"
ESCAPED_CTRL_MAP: Final[dict[str, str]] = {"n": "\n", "r": "\r", "t": "\t"}

SKIP_EXACT_LOG_FILES: Final[frozenset[str]] = frozenset(
    {"record.json", "admin-jobs-index.json", "admin-keys.json"}
)
REDACTED_MARKERS: Final[frozenset[str]] = frozenset({SECRET_MARKER, KEY_REDACTED})
SAFE_SCALAR_LITERALS: Final[frozenset[str]] = frozenset(
    {"", "true", "false", "null", "none", "~", "[]", "{}"}
)
SAFE_METRIC_SUFFIXES: Final[frozenset[str]] = frozenset({"count", "counts"})
YAML_BLOCK_CHOMPS: Final[frozenset[str]] = frozenset({"|", "|-", "|+", ">", ">-", ">+"})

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
        "content-debug",
        # Stored trace and log records: they never leave in a bundle, whether the switch is on or off.
        "telemetry",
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
    r"-----BEGIN [A-Z0-9 _-]*(?:KEY|SIGNATURE|SECRET|TOKEN|PGP|CERTIFICATE)[A-Z0-9 _-]*-----.*",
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
_SENSITIVE_HEADER: Final[re.Pattern[str]] = re.compile(
    r"(?im)\b(Authorization|Cookie|Set-Cookie|Proxy-Authorization|X-API-Key|X-Auth-Token)"
    r"[ \t]*:(?![ \t]*\[secret\][ \t]*$)[^\r\n]*"
)
_EXTRA_TOKEN_PATTERNS: Final[tuple[re.Pattern[str], ...]] = (
    re.compile(r"\bsk-ragon-[A-Za-z0-9_-]{8,}"),
    re.compile(r"\bsk-[A-Za-z0-9_-]{16,}"),
    re.compile(r"\b(?:ragon|rk|adm)_[A-Za-z0-9_-]{16,}"),
    re.compile(r"\bAGE-SECRET-KEY-1[A-Z0-9]{20,}"),
    re.compile(r"\$(?:argon2(?:id|i|d)?|2[aby]|scrypt)\$[^\s\"',;]+"),
    re.compile(r"\bpbkdf2_sha256\$[^\s\"',;]+"),
)

_KEY_ESCAPE: Final[re.Pattern[str]] = re.compile(r"\\+(?:u\{?([0-9a-fA-F]{4})\}?|([nrt])|(.))")
_KEY_WORD_SPLIT: Final[re.Pattern[str]] = re.compile(r"[A-Z]+(?=[A-Z][a-z])|[A-Z]?[a-z]+|[A-Z]+")
_BARE_TOML_KEY: Final[re.Pattern[str]] = re.compile(r"^[A-Za-z0-9_-]+$")
_LEADING_BARE_NUMBER: Final[re.Pattern[str]] = re.compile(
    r"^[ \t]*(?:[+-]?\d(?:_?\d)*(?:\.\d(?:_?\d)*)?(?:[eE][+-]?\d+)?|[+-]?(?:inf|nan))"
    r"(?:[ \t,;})\]#]|$)"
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
_TOML_LINE_PREFIX: Final[re.Pattern[str]] = re.compile(
    rf"^([ \t]*{_TOML_DOTTED_KEY_PATTERN}[ \t]*=[ \t]*)(.*)$"
)

_ESCAPED_DQ_KEY: Final[str] = r"\\*\"[^\"\r\n]+?\""
_ESCAPED_SQ_KEY: Final[str] = r"\\*'[^'\r\n]+?'"
_UNQUOTED_KEY: Final[str] = (
    r"(?:(?:\\[nrt])+[A-Za-z_][A-Za-z0-9_-]*|(?<![\w-])[A-Za-z_][A-Za-z0-9_-]*)"
)
_KEY_SEGMENT_EXPR: Final[str] = rf"(?:{_ESCAPED_DQ_KEY}|{_ESCAPED_SQ_KEY}|{_UNQUOTED_KEY})"
_DOTTED_KEY_EXPR: Final[str] = rf"{_KEY_SEGMENT_EXPR}(?:[ \t]*\.[ \t]*{_KEY_SEGMENT_EXPR})*"
_LINE_SECRET_TRIGGER: Final[re.Pattern[str]] = re.compile(
    rf"(?<![\w.-])(--[A-Za-z][A-Za-z0-9_.-]*|-[A-Za-z]{{2,}})([ \t]+|=[ \t]*)"
    rf"|({_DOTTED_KEY_EXPR})([ \t]*:(?!:)[ \t]*|[ \t]*=[ \t]*)"
    rf"|({_UNQUOTED_KEY})([ \t]*[(\[])"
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

_CAPPED_URL_USERINFO: Final[re.Pattern[str]] = re.compile(
    r"\b[A-Za-z][A-Za-z0-9+.-]*://[^/\s\"'@]+:[^/\s\"'@]+@"
)
_CAPPED_KEY_CANDIDATE: Final[re.Pattern[str]] = re.compile(
    r"(?:\\*\"([^\"\r\n]+?)\"|\\*'([^'\r\n]+?)'|([A-Za-z_][A-Za-z0-9_.-]*))[ \t]*[:=(\[]"
    r"|(?<![\w.-])(--[A-Za-z][A-Za-z0-9_.-]*|-[A-Za-z]{2,})(?:[ \t]|=)"
)

_FORBIDDEN_SURVIVORS: Final[tuple[re.Pattern[str], ...]] = (
    re.compile(r"-----BEGIN [A-Z0-9 _-]+-----"),
    re.compile(r"-----END [A-Z0-9 _-]+-----"),
    re.compile(r"\bsk-ragon-[A-Za-z0-9_-]{8,}"),
    re.compile(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{16,}"),
    re.compile(r"\b(?:ragon|rk|adm)_[A-Za-z0-9_-]{16,}"),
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
    _SSH_PUBLIC_KEY_LINE,
    re.compile(r"\b[A-Za-z][A-Za-z0-9+.-]*://(?![^\s/@]*\[secret\])[^/\s\"'@]+:[^/\s\"'@]+@"),
)


def _redacted_json(value: object, *, indent: int | None = None, sort_keys: bool = False) -> str:
    rendered = json.dumps(value, indent=indent, sort_keys=sort_keys, ensure_ascii=False)
    # json.loads accepts escaped lone surrogates, which UTF-8 cannot represent literally.
    return rendered.encode("utf-8", errors="backslashreplace").decode("utf-8")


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
        cleaned = cls._unescape_key(name).strip().strip("\"'\\").lstrip("-")
        if not cleaned:
            return False
        if cleaned.lower() in SECRET_WORDS:
            return True
        parts = [part.lower() for part in _KEY_WORD_SPLIT.findall(cleaned)]
        return any(part in SECRET_WORDS for part in parts)

    @classmethod
    def _is_count_metric_key(cls, name: str) -> bool:
        cleaned = cls._unescape_key(name).strip().strip("\"'\\").lstrip("-")
        parts = [part.lower() for part in _KEY_WORD_SPLIT.findall(cleaned)]
        if not parts or not cls.secret_key_name(name):
            return False
        return (
            parts[-1] in SAFE_METRIC_SUFFIXES or tuple(parts[-IN_USE_SUFFIX_LEN:]) == IN_USE_SUFFIX
        )

    @classmethod
    def _allows_numeric_count_prefix(cls, key: str, sep: str, rest: str) -> bool:
        if sep.endswith(OPEN_BRACKET) or not cls._is_count_metric_key(key):
            return False
        return bool(_LEADING_BARE_NUMBER.match(rest))

    @staticmethod
    def _unescape_key(raw: str) -> str:
        if BACKSLASH_CHAR not in raw:
            return raw

        def decode_match(match: re.Match[str]) -> str:
            hex_digits = match.group(1)
            if hex_digits is not None:
                code = int(hex_digits, HEX_BASE)
                return "" if SURROGATE_MIN <= code <= SURROGATE_MAX else chr(code)
            ctrl = match.group(2)
            if ctrl is not None:
                return ESCAPED_CTRL_MAP.get(ctrl, ctrl)
            return match.group(3) or ""

        return _KEY_ESCAPE.sub(decode_match, raw).rstrip(BACKSLASH_CHAR)

    @classmethod
    def scrub_toml_text(
        cls,
        text: str,
        *,
        redactor: LogRedactor | None = None,
        extra_secrets: Sequence[str] = (),
    ) -> tuple[str, int]:
        """Parse TOML, scrub secret keys/tables structurally, and re-emit TOML.

        Unparseable input is replaced with a single `[secret]` line so partial or broken TOML
        never leaks unparsed values.

        Args:
            text: Raw UTF-8 TOML text.
            redactor: Machine-scoped `LogRedactor`; built with `for_machine()` when omitted.
            extra_secrets: Literal secret values known on this node to scrub and verify absent.

        Returns:
            tuple[str, int]: `(scrubbed_toml_or_marker, replacement_count)`.

        Raises:
            SupportBundleError: On NUL bytes or failed post-scrub verification.
        """
        if NUL_CHAR in text:
            raise SupportBundleError("Binary or NUL-containing input refused by bundle redactor.")
        active = redactor if redactor is not None else cls._default_redactor()
        if text.strip() == SECRET_MARKER:
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n", 0, is_toml=True, redactor=active, extra_secrets=extra_secrets
            )
        try:
            parsed = toml_reader.loads(text)
            scrubbed_tree, count = cls._scrub_structured_mapping(
                tuple(parsed.items()),
                under_secret=False,
                redactor=active,
                extra_secrets=extra_secrets,
                depth=0,
                preserve_tables=True,
            )
            rendered = cls._dump_toml(scrubbed_tree)
        except (toml_reader.TOMLDecodeError, RecursionError, ValueError):
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n", 1, is_toml=True, redactor=active, extra_secrets=extra_secrets
            )
        if len(rendered.encode("utf-8")) > MAX_MEMBER_BYTES:
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n",
                max(count, 1),
                is_toml=True,
                redactor=active,
                extra_secrets=extra_secrets,
            )
        return cls._finalize_grammar_text(
            rendered, count, is_toml=True, redactor=active, extra_secrets=extra_secrets
        )

    @classmethod
    def scrub_json_text(
        cls,
        text: str,
        *,
        redactor: LogRedactor | None = None,
        extra_secrets: Sequence[str] = (),
    ) -> tuple[str, int]:
        """Parse whole JSON, scrub secret keys/containers structurally, and re-emit canonical JSON.

        Unparseable or truncated JSON is replaced with a single `[secret]` line.

        Args:
            text: Raw UTF-8 JSON document.
            redactor: Machine-scoped `LogRedactor`; built with `for_machine()` when omitted.
            extra_secrets: Literal secret values known on this node to scrub and verify absent.

        Returns:
            tuple[str, int]: `(scrubbed_json_or_marker, replacement_count)`.

        Raises:
            SupportBundleError: On NUL bytes or failed post-scrub verification.
        """
        if NUL_CHAR in text:
            raise SupportBundleError("Binary or NUL-containing input refused by bundle redactor.")
        active = redactor if redactor is not None else cls._default_redactor()
        if text.strip() == SECRET_MARKER:
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n", 0, is_toml=False, redactor=active, extra_secrets=extra_secrets
            )
        parsed_ok, parsed = cls._decode_whole_json(text)
        if not parsed_ok:
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n", 1, is_toml=False, redactor=active, extra_secrets=extra_secrets
            )
        try:
            scrubbed_obj, count = cls._scrub_structured_value(
                parsed,
                under_secret=False,
                redactor=active,
                extra_secrets=extra_secrets,
                depth=0,
                preserve_tables=False,
            )
            rendered = _redacted_json(scrubbed_obj, indent=JSON_INDENT, sort_keys=True)
            rendered += NEWLINE_CHAR
            if len(rendered.encode("utf-8")) > MAX_MEMBER_BYTES:
                rendered = _redacted_json(scrubbed_obj, sort_keys=True)
                rendered += NEWLINE_CHAR
        except (RecursionError, ValueError):
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n", 1, is_toml=False, redactor=active, extra_secrets=extra_secrets
            )
        if len(rendered.encode("utf-8")) > MAX_MEMBER_BYTES:
            return cls._finalize_grammar_text(
                f"{SECRET_MARKER}\n",
                max(count, 1),
                is_toml=False,
                redactor=active,
                extra_secrets=extra_secrets,
            )
        return cls._finalize_grammar_text(
            rendered, count, is_toml=False, redactor=active, extra_secrets=extra_secrets
        )

    @classmethod
    def redact_text(
        cls,
        text: str,
        *,
        redactor: LogRedactor | None = None,
        extra_secrets: Sequence[str] = (),
    ) -> tuple[str, int]:
        """Scrub secrets, keys, credentials, and machine identities from free-text or JSONL logs.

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
        cleaned, replacements = cls._scrub_free_text_core(
            text, redactor=active, extra_secrets=extra_secrets, depth=0
        )
        return cls._finalize_redacted_text(cleaned, replacements, extra_secrets=extra_secrets)

    @classmethod
    def _scrub_free_text_core(
        cls,
        text: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, int]:
        cleaned, replacements = cls._redact_literals_and_tokens(text, extra_secrets=extra_secrets)
        whole_json_ok, whole_json = cls._decode_whole_json_container(cleaned)
        if whole_json_ok:
            return cls._render_scrubbed_json_container(
                (text, cleaned),
                whole_json,
                replacements=replacements,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
            )

        cleaned, count = cls._redact_free_text_lines(
            cleaned, redactor=redactor, extra_secrets=extra_secrets, depth=depth
        )
        replacements += count
        before_counts = sum(redactor.counts.values())
        cleaned = redactor.redact(cleaned, level="info")
        replacements += sum(redactor.counts.values()) - before_counts
        cleaned, count = cls._redact_free_text_lines(
            cleaned, redactor=redactor, extra_secrets=extra_secrets, depth=depth
        )
        replacements += count
        return cleaned, replacements

    @classmethod
    def _render_scrubbed_json_container(
        cls,
        texts: tuple[str, str],
        whole_json: object,
        *,
        replacements: int,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, int]:
        original, cleaned = texts
        try:
            scrubbed_obj, json_count = cls._scrub_structured_value(
                whole_json,
                under_secret=False,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
                preserve_tables=False,
            )
            if json_count == 0 and replacements == 0:
                return original, 0
            pretty = NEWLINE_CHAR in cleaned.strip()
            rendered = _redacted_json(
                scrubbed_obj, indent=JSON_INDENT if pretty else None, sort_keys=pretty
            )
        except (RecursionError, ValueError):
            suffix = NEWLINE_CHAR if cleaned.endswith(NEWLINE_CHAR) else ""
            return f"{SECRET_MARKER}{suffix}", replacements + 1
        if cleaned.endswith(NEWLINE_CHAR):
            rendered += NEWLINE_CHAR
        return rendered, replacements + json_count

    @classmethod
    def _finalize_grammar_text(
        cls,
        cleaned: str,
        replacements: int,
        *,
        is_toml: bool,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
    ) -> tuple[str, int]:
        out = cls._apply_redactor_hook(cleaned) if cls.redactor_hook is not None else cleaned
        name = f"entry{TOML_SUFFIX}" if is_toml else f"entry{JSON_SUFFIX}"
        cls._verify_entry_by_name(name, out, redactor=redactor, extra_secrets=extra_secrets)
        return out, replacements

    @classmethod
    def _finalize_redacted_text(
        cls, cleaned: str, replacements: int, *, extra_secrets: Sequence[str]
    ) -> tuple[str, int]:
        out = cls._apply_redactor_hook(cleaned) if cls.redactor_hook is not None else cleaned
        cls.verify_clean(out, extra_secrets=extra_secrets)
        return out, replacements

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

    @staticmethod
    def _decode_whole_json(text: str) -> tuple[bool, object]:
        stripped = text.strip()
        if not stripped:
            return False, None
        decoder = json.JSONDecoder(object_pairs_hook=tuple)
        try:
            parsed, end = decoder.raw_decode(stripped)
        except (json.JSONDecodeError, RecursionError, ValueError):
            return False, None
        return end == len(stripped), parsed

    @classmethod
    def _decode_whole_json_container(cls, text: str) -> tuple[bool, object]:
        stripped = text.strip()
        if not stripped.startswith((OPEN_BRACE, OPEN_BRACKET)):
            return False, None
        if OPEN_BRACE in stripped and len(stripped) > MAX_CAP_UNESCAPE_PASSES * READ_CHUNK_BYTES:
            return False, None
        return cls._decode_whole_json(stripped)

    @classmethod
    def _redact_literals_and_tokens(
        cls, text: str, *, extra_secrets: Sequence[str]
    ) -> tuple[str, int]:
        replacements = 0
        cleaned = text
        for literal in sorted(
            {
                item
                for item in extra_secrets
                if len(item) >= MIN_LITERAL_SECRET_LEN and item not in REDACTED_MARKERS
            },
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
            next_text, count = pattern.subn(marker, cleaned)
            if next_text != cleaned:
                cleaned = next_text
                replacements += count
        for pattern in _EXTRA_TOKEN_PATTERNS:
            next_text, count = pattern.subn(SECRET_MARKER, cleaned)
            if next_text != cleaned:
                cleaned = next_text
                replacements += count
        return cleaned, replacements

    @classmethod
    def _is_redacted_atom(cls, raw_value: str) -> bool:
        stripped = raw_value.strip()
        if stripped in REDACTED_MARKERS or stripped.lower() in SAFE_SCALAR_LITERALS:
            return True
        for quote in (*TRIPLE_QUOTES, '"', "'"):
            if (
                len(stripped) >= len(quote) * JSON_INDENT
                and stripped.startswith(quote)
                and stripped.endswith(quote)
            ):
                inner = stripped[len(quote) : -len(quote)].strip()
                return inner in REDACTED_MARKERS or inner.lower() in SAFE_SCALAR_LITERALS
        if (
            len(stripped) >= JSON_INDENT
            and stripped.startswith(OPEN_BRACKET)
            and stripped.endswith(CLOSE_BRACKET)
        ):
            items = [part.strip() for part in stripped[1:-1].split(",") if part.strip()]
            return bool(items) and all(cls._is_redacted_atom(item) for item in items)
        return False

    @classmethod
    def _is_already_redacted_rhs(cls, rest: str) -> bool:
        candidate = rest.strip()
        if cls._is_redacted_atom(candidate):
            return True
        while (
            candidate and candidate[-1] in TRAILING_CLOSERS and not cls._is_redacted_atom(candidate)
        ):
            candidate = candidate[:-1].rstrip()
        return bool(candidate) and cls._is_redacted_atom(candidate)

    @classmethod
    def _scrub_structured_value(
        cls,
        node: object,
        *,
        under_secret: bool,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
        preserve_tables: bool,
    ) -> tuple[object, int]:
        if isinstance(node, (tuple, Mapping)):
            pairs = node if isinstance(node, tuple) else tuple((str(k), v) for k, v in node.items())
            return cls._scrub_structured_mapping(
                pairs,
                under_secret=under_secret,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
                preserve_tables=preserve_tables,
            )
        if isinstance(node, list):
            return cls._scrub_structured_list(
                node,
                under_secret=under_secret,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
                preserve_tables=preserve_tables,
            )
        if not under_secret:
            return (
                cls._scrub_string_leaf(
                    node, redactor=redactor, extra_secrets=extra_secrets, depth=depth
                )
                if isinstance(node, str)
                else (node, 0)
            )
        is_spared = (
            node is None
            or isinstance(node, bool)
            or (isinstance(node, str) and cls._is_redacted_atom(node))
        )
        return (node, 0) if is_spared else (SECRET_MARKER, 1)

    @classmethod
    def _scrub_structured_mapping(
        cls,
        pairs: Sequence[tuple[str, object]],
        *,
        under_secret: bool,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
        preserve_tables: bool,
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
            clean_key, key_count = cls._scrub_plain_identities(
                key, redactor=redactor, extra_secrets=extra_secrets
            )
            clean_val, count = cls._scrub_structured_value(
                val,
                under_secret=child_secret,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
                preserve_tables=preserve_tables,
            )
            out_dict[clean_key] = clean_val
            total += count + key_count
        return out_dict, total

    @classmethod
    def _scrub_structured_list(
        cls,
        items: Sequence[object],
        *,
        under_secret: bool,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
        preserve_tables: bool,
    ) -> tuple[object, int]:
        if under_secret and items and not any(isinstance(item, (tuple, Mapping)) for item in items):
            if all(isinstance(item, str) and cls._is_redacted_atom(item) for item in items):
                return list(items), 0
            return [SECRET_MARKER], 1
        out_list: list[object] = []
        total = 0
        for item in items:
            clean_item, count = cls._scrub_structured_value(
                item,
                under_secret=under_secret,
                redactor=redactor,
                extra_secrets=extra_secrets,
                depth=depth,
                preserve_tables=preserve_tables,
            )
            out_list.append(clean_item)
            total += count
        return out_list, total

    @classmethod
    def _scrub_string_leaf(
        cls,
        value: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, int]:
        if cls._is_redacted_atom(value):
            return value, 0
        if depth >= MAX_EMBEDDED_REDACT_DEPTH:
            if cls._capped_string_has_secret(value, extra_secrets=extra_secrets):
                return SECRET_MARKER, 1
            return cls._scrub_plain_identities(
                value, redactor=redactor, extra_secrets=extra_secrets
            )
        unwrapped = cls._scrub_quoted_json_string(
            value, redactor=redactor, extra_secrets=extra_secrets, depth=depth
        )
        if unwrapped is not None:
            return unwrapped
        return cls._scrub_free_text_core(
            value, redactor=redactor, extra_secrets=extra_secrets, depth=depth + 1
        )

    @classmethod
    def _scrub_plain_identities(
        cls, value: str, *, redactor: LogRedactor, extra_secrets: Sequence[str]
    ) -> tuple[str, int]:
        cleaned, count = cls._redact_literals_and_tokens(value, extra_secrets=extra_secrets)
        before = sum(redactor.counts.values())
        cleaned = redactor.redact(cleaned, level="info")
        return cleaned, count + (sum(redactor.counts.values()) - before)

    @classmethod
    def _scrub_quoted_json_string(
        cls,
        value: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, int] | None:
        stripped = value.strip()
        if not (stripped.startswith('"') and stripped.endswith('"')):
            return None
        try:
            decoded = json.loads(stripped)
        except (json.JSONDecodeError, RecursionError, ValueError):
            return None
        if not isinstance(decoded, str):
            return None
        scrubbed_inner, inner_count = cls._scrub_string_leaf(
            decoded, redactor=redactor, extra_secrets=extra_secrets, depth=depth + 1
        )
        if inner_count == 0:
            return value, 0
        return _redacted_json(scrubbed_inner), inner_count

    @classmethod
    def _capped_string_has_secret(cls, value: str, *, extra_secrets: Sequence[str] = ()) -> bool:
        if cls._is_redacted_atom(value):
            return False
        probe = cls._unescape_capped_probe(value)
        if cls._has_literal_or_survivor_pattern(
            value, extra_secrets=extra_secrets
        ) or cls._has_literal_or_survivor_pattern(probe, extra_secrets=extra_secrets):
            return True
        if any(cls._toml_secret_header(line) for line in probe.splitlines()):
            return True
        return any(
            cls.secret_key_name(match.group(match.lastindex or 0))
            for match in _CAPPED_KEY_CANDIDATE.finditer(probe)
        )

    @classmethod
    def _has_literal_or_survivor_pattern(
        cls, candidate: str, *, extra_secrets: Sequence[str] = ()
    ) -> bool:
        if any(pattern.search(candidate) for pattern in _FORBIDDEN_SURVIVORS):
            return True
        if _CAPPED_URL_USERINFO.search(candidate) is not None:
            return True
        return cls._redact_literals_and_tokens(candidate, extra_secrets=extra_secrets)[1] > 0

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
    def _dump_toml(cls, data: Mapping[str, object]) -> str:
        chunks: list[str] = []
        cls._emit_toml_table(data, (), chunks, is_root=True)
        rendered = "".join(chunks).lstrip(NEWLINE_CHAR)
        return rendered if rendered.endswith(NEWLINE_CHAR) or not rendered else f"{rendered}\n"

    @classmethod
    def _emit_toml_table(
        cls,
        table: Mapping[str, object],
        path: tuple[str, ...],
        chunks: list[str],
        *,
        is_root: bool,
    ) -> None:
        scalars: list[tuple[str, object]] = []
        subtables: list[tuple[str, Mapping[str, object]]] = []
        table_arrays: list[tuple[str, list[Mapping[str, object]]]] = []
        for key in sorted(table.keys()):
            val = table[key]
            if isinstance(val, Mapping):
                subtables.append((key, val))
            elif cls._is_toml_table_array(val):
                assert isinstance(val, list)
                table_arrays.append((key, val))
            else:
                scalars.append((key, val))

        if not is_root and (scalars or (not subtables and not table_arrays)):
            chunks.append(f"\n[{cls._format_toml_path(path)}]\n")
        for key, val in scalars:
            chunks.append(f"{cls._format_toml_key(key)} = {cls._format_toml_value(val)}\n")
        for key, sub in subtables:
            cls._emit_toml_table(sub, (*path, key), chunks, is_root=False)
        for key, items in table_arrays:
            arr_path = (*path, key)
            for item in items:
                chunks.append(f"\n[[{cls._format_toml_path(arr_path)}]]\n")
                cls._emit_toml_array_item(item, arr_path, chunks)

    @classmethod
    def _emit_toml_array_item(
        cls, item: Mapping[str, object], path: tuple[str, ...], chunks: list[str]
    ) -> None:
        subtables: list[tuple[str, Mapping[str, object]]] = []
        table_arrays: list[tuple[str, list[Mapping[str, object]]]] = []
        for key in sorted(item.keys()):
            val = item[key]
            if isinstance(val, Mapping):
                subtables.append((key, val))
            elif cls._is_toml_table_array(val):
                assert isinstance(val, list)
                table_arrays.append((key, val))
            else:
                chunks.append(f"{cls._format_toml_key(key)} = {cls._format_toml_value(val)}\n")
        for key, sub in subtables:
            cls._emit_toml_table(sub, (*path, key), chunks, is_root=False)
        for key, items in table_arrays:
            arr_path = (*path, key)
            for sub_item in items:
                chunks.append(f"\n[[{cls._format_toml_path(arr_path)}]]\n")
                cls._emit_toml_array_item(sub_item, arr_path, chunks)

    @staticmethod
    def _is_toml_table_array(val: object) -> bool:
        return isinstance(val, list) and bool(val) and all(isinstance(x, Mapping) for x in val)

    @classmethod
    def _format_toml_path(cls, path: Sequence[str]) -> str:
        return ".".join(cls._format_toml_key(part) for part in path)

    @staticmethod
    def _format_toml_key(key: str) -> str:
        if _BARE_TOML_KEY.fullmatch(key):
            return key
        return json.dumps(key, ensure_ascii=False).replace(DEL_CHAR, DEL_ESCAPE)

    @classmethod
    def _format_toml_value(cls, val: object) -> str:
        if isinstance(val, list):
            return "[" + ", ".join(cls._format_toml_value(item) for item in val) + "]"
        if isinstance(val, Mapping):
            return cls._format_toml_inline_table(val)
        return cls._format_toml_scalar(val)

    @classmethod
    def _format_toml_inline_table(cls, val: Mapping[object, object]) -> str:
        if not val:
            return "{}"
        pairs = [
            f"{cls._format_toml_key(str(k))} = {cls._format_toml_value(v)}"
            for k, v in sorted(val.items(), key=lambda kv: str(kv[0]))
        ]
        return "{ " + ", ".join(pairs) + " }"

    @staticmethod
    def _format_toml_scalar(val: object) -> str:
        if isinstance(val, bool):
            return "true" if val else "false"
        if isinstance(val, int):
            return str(val)
        if isinstance(val, float):
            return SupportBundle._format_toml_float(val)
        if isinstance(val, str):
            return json.dumps(val, ensure_ascii=False).replace(DEL_CHAR, DEL_ESCAPE)
        if isinstance(val, (datetime, date, time)):
            return val.isoformat()
        return json.dumps(str(val), ensure_ascii=False)

    @staticmethod
    def _format_toml_float(val: float) -> str:
        if math.isnan(val):
            return "nan"
        if math.isinf(val):
            return "inf" if val > 0 else "-inf"
        return repr(val)

    @classmethod
    def _redact_structured_pairs(cls, text: str) -> tuple[str, int]:
        active = cls._default_redactor()
        return cls._redact_free_text_lines(text, redactor=active, extra_secrets=(), depth=0)

    @classmethod
    def _redact_free_text_lines(
        cls,
        text: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, int]:
        if not text:
            return text, 0
        lines = text.splitlines(keepends=True)
        out: list[str] = []
        replaced = 0
        idx = 0
        while idx < len(lines):
            if cls._toml_secret_header(lines[idx]):
                idx, chunk, count = cls._consume_toml_secret_section(lines, idx)
            elif (yaml_indent := cls._yaml_secret_heading_indent(lines[idx])) is not None:
                idx, chunk, count = cls._consume_yaml_secret_block(lines, idx, yaml_indent)
            else:
                idx, chunk, count = cls._scrub_line_with_continuations(
                    lines,
                    idx,
                    redactor=redactor,
                    extra_secrets=extra_secrets,
                    depth=depth,
                )
            out.append(chunk)
            replaced += count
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
    def _consume_toml_secret_section(
        cls, lines: Sequence[str], header_idx: int
    ) -> tuple[int, str, int]:
        out: list[str] = [lines[header_idx]]
        replaced = 0
        idx = header_idx + 1
        while idx < len(lines):
            stripped = lines[idx].strip()
            if not stripped or stripped.startswith("#"):
                out.append(lines[idx])
                idx += 1
                continue
            if _TOML_HEADER.match(stripped) or EQUALS_CHAR not in stripped:
                break
            idx, scrubbed_entry, count = cls._scrub_toml_section_entry(lines, idx)
            out.append(scrubbed_entry)
            replaced += count
        return idx, "".join(out), replaced

    @classmethod
    def _scrub_toml_section_entry(
        cls, lines: Sequence[str], start_idx: int
    ) -> tuple[int, str, int]:
        line = lines[start_idx]
        ending = line[len(line.rstrip("\r\n")) :]
        body = line[: len(line) - len(ending)]
        match = _TOML_LINE_PREFIX.match(body)
        if match is None:
            return start_idx + 1, line, 0
        prefix, rhs = match.group(1), match.group(2)
        depth, triple, _ = cls._advance_delim_state(rhs, 0, None, stop_on_zero=False)
        end_idx = start_idx + 1
        if depth == 0 and triple is None and cls._is_already_redacted_rhs(rhs):
            return end_idx, line, 0
        while end_idx < len(lines) and (depth > 0 or triple is not None):
            cont_body = lines[end_idx].rstrip("\r\n")
            depth, triple, _ = cls._advance_delim_state(
                cont_body, depth, triple, stop_on_zero=False
            )
            ending = lines[end_idx][len(cont_body) :]
            end_idx += 1
        return end_idx, f'{prefix}"{SECRET_MARKER}"{ending or NEWLINE_CHAR}', 1

    @classmethod
    def _yaml_secret_heading_indent(cls, line: str) -> int | None:
        body = line.rstrip("\r\n")
        match = _YAML_BLOCK_HEADING.match(body)
        if match is None:
            return None
        key = match.group(2) or match.group(3) or match.group(4) or ""
        return len(match.group(1)) if cls.secret_key_name(key) else None

    @classmethod
    def _consume_yaml_secret_block(
        cls, lines: Sequence[str], heading_idx: int, base_indent: int
    ) -> tuple[int, str, int]:
        out: list[str] = [lines[heading_idx]]
        replaced = 0
        idx = heading_idx + 1
        while idx < len(lines):
            body = lines[idx].rstrip("\r\n")
            stripped = body.lstrip(" ")
            if not stripped or stripped.startswith("#"):
                out.append(lines[idx])
                idx += 1
                continue
            indent = len(body) - len(stripped)
            if not cls._stays_in_yaml_block(stripped, indent, base_indent):
                break
            scrubbed_line, count = cls._scrub_yaml_secret_line(lines[idx])
            out.append(scrubbed_line)
            replaced += count
            idx += 1
        return idx, "".join(out), replaced

    @staticmethod
    def _stays_in_yaml_block(stripped: str, indent: int, base_indent: int) -> bool:
        if indent > base_indent:
            return True
        return indent == base_indent and (stripped == YAML_DASH_ITEM or stripped.startswith("- "))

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
    def _scrub_line_with_continuations(
        cls,
        lines: Sequence[str],
        start_idx: int,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[int, str, int]:
        line = lines[start_idx]
        ending = line[len(line.rstrip("\r\n")) :]
        body = line[: len(line) - len(ending)]
        prefix_done, tail, json_count = cls._scrub_inline_json_spans(
            body, redactor=redactor, extra_secrets=extra_secrets, depth=depth
        )
        trigger = cls._find_line_secret_trigger(tail)
        if trigger is None:
            rebuilt = f"{prefix_done}{tail}{ending}"
            return start_idx + 1, (rebuilt if json_count > 0 else line), json_count

        cut_pos, close_char, open_depth, open_triple = trigger
        kept_head = f"{prefix_done}{tail[:cut_pos]}"
        if open_depth == 0 and open_triple is None:
            return start_idx + 1, f"{kept_head}{SECRET_MARKER}{close_char}{ending}", json_count + 1

        next_idx, closing_tail, final_ending, extra_count = cls._consume_open_container(
            lines,
            start_idx + 1,
            delim_state=(open_depth, open_triple),
            redactor=redactor,
            extra_secrets=extra_secrets,
            depth=depth,
        )
        effective_ending = final_ending if final_ending else ending
        return (
            next_idx,
            f"{kept_head}{SECRET_MARKER}{close_char}{closing_tail}{effective_ending}",
            json_count + 1 + extra_count,
        )

    @classmethod
    def _scrub_inline_json_spans(
        cls,
        body: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[str, str, int]:
        if OPEN_BRACE not in body:
            return "", body, 0
        decoder = json.JSONDecoder(object_pairs_hook=tuple)
        done_parts: list[str] = []
        cursor = 0
        replaced = 0
        pos = body.find(OPEN_BRACE)
        while pos != -1:
            segment_before = body[cursor:pos]
            if cls._find_line_secret_trigger(segment_before) is not None:
                return "".join(done_parts), body[cursor:], replaced
            try:
                parsed, end = decoder.raw_decode(body, pos)
            except json.JSONDecodeError:
                pos = body.find(OPEN_BRACE, pos + 1)
                continue
            except (RecursionError, ValueError):
                done_parts.append(segment_before)
                done_parts.append(SECRET_MARKER)
                return "".join(done_parts), "", replaced + 1
            try:
                scrubbed_obj, count = cls._scrub_structured_value(
                    parsed,
                    under_secret=False,
                    redactor=redactor,
                    extra_secrets=extra_secrets,
                    depth=depth,
                    preserve_tables=False,
                )
                rendered_span = _redacted_json(scrubbed_obj) if count > 0 else body[pos:end]
            except (RecursionError, ValueError):
                done_parts.append(segment_before)
                done_parts.append(SECRET_MARKER)
                return "".join(done_parts), "", replaced + 1
            done_parts.append(segment_before)
            done_parts.append(rendered_span)
            replaced += count
            cursor = end
            pos = body.find(OPEN_BRACE, cursor)
        return "".join(done_parts), body[cursor:], replaced

    @classmethod
    def _find_line_secret_trigger(cls, segment: str) -> tuple[int, str, int, str | None] | None:
        for match in _LINE_SECRET_TRIGGER.finditer(segment):
            key, sep = cls._extract_trigger_key_and_sep(match)
            if not cls.secret_key_name(key):
                continue
            rest = segment[match.end() :]
            if cls._allows_numeric_count_prefix(key, sep, rest):
                continue
            if cls._is_already_redacted_rhs(rest):
                continue
            close_char = (
                CLOSE_PAREN
                if sep.endswith(OPEN_PAREN)
                else (CLOSE_BRACKET if sep.endswith(OPEN_BRACKET) else "")
            )
            init_depth = 1 if close_char else 0
            open_depth, open_triple, _ = cls._advance_delim_state(
                rest, init_depth, None, stop_on_zero=False
            )
            return match.end(), close_char, open_depth, open_triple
        return None

    @staticmethod
    def _extract_trigger_key_and_sep(match: re.Match[str]) -> tuple[str, str]:
        if match.group(1) is not None:
            return match.group(1), match.group(2) or ""
        if match.group(3) is not None:
            return match.group(3), match.group(4) or ""
        return match.group(5) or "", match.group(6) or ""

    @classmethod
    def _consume_open_container(
        cls,
        lines: Sequence[str],
        idx: int,
        *,
        delim_state: tuple[int, str | None],
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        depth: int,
    ) -> tuple[int, str, str, int]:
        cur_depth, cur_triple = delim_state
        last_ending = ""
        while idx < len(lines) and (cur_depth > 0 or cur_triple is not None):
            line = lines[idx]
            last_ending = line[len(line.rstrip("\r\n")) :]
            body = line[: len(line) - len(last_ending)]
            cur_depth, cur_triple, closed_at = cls._advance_delim_state(
                body, cur_depth, cur_triple, stop_on_zero=True
            )
            idx += 1
            if closed_at is not None:
                rem = body[closed_at:]
                if not rem.strip():
                    return idx, "", last_ending, 0
                _, scrubbed_rem, rem_count = cls._scrub_line_with_continuations(
                    [rem],
                    0,
                    redactor=redactor,
                    extra_secrets=extra_secrets,
                    depth=depth,
                )
                return idx, scrubbed_rem, last_ending, rem_count
        return idx, "", last_ending, 0

    @classmethod
    def _advance_delim_state(
        cls,
        segment: str,
        depth: int,
        triple: str | None,
        *,
        stop_on_zero: bool,
    ) -> tuple[int, str | None, int | None]:
        cur_depth = depth
        cur_triple = triple
        quote: str | None = None
        idx = 0
        length = len(segment)
        while idx < length:
            if cur_triple is not None:
                pos = segment.find(cur_triple, idx)
                if pos == -1:
                    return cur_depth, cur_triple, None
                idx = pos + TRIPLE_QUOTE_LEN
                cur_triple = None
                if stop_on_zero and cur_depth == 0:
                    return 0, None, idx
                continue
            if quote is not None:
                idx, quote = cls._step_single_line_quote(segment, idx, quote)
                continue
            cur_depth, cur_triple, quote, step = cls._step_unquoted_delim(segment, idx, cur_depth)
            idx += step
            if stop_on_zero and cur_depth == 0 and cur_triple is None:
                return 0, None, idx
        return cur_depth, cur_triple, None

    @staticmethod
    def _step_single_line_quote(segment: str, idx: int, quote: str) -> tuple[int, str | None]:
        ch = segment[idx]
        if ch == BACKSLASH_CHAR:
            return idx + JSON_INDENT, quote
        if ch == quote:
            return idx + 1, None
        return idx + 1, quote

    @staticmethod
    def _step_unquoted_delim(
        segment: str, idx: int, cur_depth: int
    ) -> tuple[int, str | None, str | None, int]:
        for delim in TRIPLE_QUOTES:
            if segment.startswith(delim, idx):
                return cur_depth, delim, None, TRIPLE_QUOTE_LEN
        ch = segment[idx]
        if ch in QUOTE_CHARS:
            return cur_depth, None, ch, 1
        if ch in OPEN_DELIMS:
            return cur_depth + 1, None, None, 1
        if ch in CLOSE_DELIMS:
            return max(0, cur_depth - 1), None, None, 1
        return cur_depth, None, None, 1

    @classmethod
    def _verify_common_survivors(cls, text: str, *, extra_secrets: Sequence[str] = ()) -> None:
        if NUL_CHAR in text:
            raise SupportBundleError("NUL byte detected in scrubbed bundle entry.")
        for literal in extra_secrets:
            if (
                len(literal) >= MIN_LITERAL_SECRET_LEN
                and literal not in REDACTED_MARKERS
                and literal in text
            ):
                raise SupportBundleError("Known secret survived support bundle redaction.")
        for pattern in _FORBIDDEN_SURVIVORS:
            if pattern.search(text):
                raise SupportBundleError("Secret pattern survived support bundle redaction.")

    @classmethod
    def verify_clean(cls, text: str, *, extra_secrets: Sequence[str] = ()) -> None:
        """Fail closed when any secret pattern, key header, NUL byte, or literal secret remains.

        Args:
            text: Redacted text candidate.
            extra_secrets: Literal secret values that must be absent.

        Raises:
            SupportBundleError: When any prohibited token, structured secret, or literal remains.
        """
        cls._verify_common_survivors(text, extra_secrets=extra_secrets)
        active = cls._default_redactor()
        whole_json_ok, whole_json = cls._decode_whole_json_container(text)
        if whole_json_ok:
            try:
                _, pending_json = cls._scrub_structured_value(
                    whole_json,
                    under_secret=False,
                    redactor=active,
                    extra_secrets=extra_secrets,
                    depth=0,
                    preserve_tables=False,
                )
            except (RecursionError, ValueError) as exc:
                raise SupportBundleError(
                    "JSON candidate exceeded structural verification limits."
                ) from exc
            if pending_json > 0:
                raise SupportBundleError(
                    "Structured secret value survived support bundle redaction."
                )
            return
        _, pending_lines = cls._redact_free_text_lines(
            text, redactor=active, extra_secrets=extra_secrets, depth=0
        )
        if pending_lines > 0:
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
        active = cls._default_redactor()
        for member in members:
            cls._verify_member_header(member)
            if member.size < 0 or member.size > MAX_MEMBER_BYTES:
                raise SupportBundleError("Support bundle member size exceeds cap.")
            total += member.size
            if total > MAX_TOTAL_RAW_BYTES * JSON_INDENT:
                raise SupportBundleError("Support bundle uncompressed size exceeds cap.")
            extracted = archive.extractfile(member)
            if extracted is None:
                raise SupportBundleError("Support bundle member could not be read.")
            raw_member = extracted.read(MAX_MEMBER_BYTES + 1)
            if len(raw_member) > MAX_MEMBER_BYTES or len(raw_member) != member.size:
                raise SupportBundleError("Support bundle member size exceeds cap.")
            text = raw_member.decode("utf-8")
            cls._verify_entry_by_name(
                member.name, text, redactor=active, extra_secrets=extra_secrets
            )
        return len(members)

    @classmethod
    def _verify_entry_by_name(
        cls,
        member_name: str,
        text: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
    ) -> None:
        cls._verify_common_survivors(text, extra_secrets=extra_secrets)
        lower_name = member_name.lower()
        if lower_name.endswith((TOML_SUFFIX, JSON_SUFFIX)):
            cls._verify_member_grammar(
                lower_name, text, redactor=redactor, extra_secrets=extra_secrets
            )
            return
        cls.verify_clean(text, extra_secrets=extra_secrets)

    @classmethod
    def _verify_member_grammar(
        cls,
        lower_name: str,
        text: str,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
    ) -> None:
        if text.strip() == SECRET_MARKER:
            return
        if lower_name.endswith(TOML_SUFFIX):
            try:
                parsed_toml = toml_reader.loads(text)
                _, pending = cls._scrub_structured_mapping(
                    tuple(parsed_toml.items()),
                    under_secret=False,
                    redactor=redactor,
                    extra_secrets=extra_secrets,
                    depth=0,
                    preserve_tables=True,
                )
            except (toml_reader.TOMLDecodeError, RecursionError, ValueError) as exc:
                raise SupportBundleError("TOML bundle member failed grammar verification.") from exc
            if pending > 0:
                raise SupportBundleError("Secret survived in TOML bundle member.")
        elif lower_name.endswith(JSON_SUFFIX):
            ok, parsed_json = cls._decode_whole_json(text)
            if not ok:
                raise SupportBundleError("JSON bundle member failed grammar verification.")
            try:
                _, pending = cls._scrub_structured_value(
                    parsed_json,
                    under_secret=False,
                    redactor=redactor,
                    extra_secrets=extra_secrets,
                    depth=0,
                    preserve_tables=False,
                )
            except (RecursionError, ValueError) as exc:
                raise SupportBundleError("JSON bundle member failed grammar verification.") from exc
            if pending > 0:
                raise SupportBundleError("Secret survived in JSON bundle member.")

    @classmethod
    def _verify_member_header(cls, member: tarfile.TarInfo) -> None:
        parts = Path(member.name).parts
        if (
            not member.isfile()
            or not parts
            or BACKSLASH_CHAR in member.name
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
        content_records: Sequence[str] = (),
    ) -> dict[str, int | str]:
        """Collect, scrub, verify, and atomically write a support bundle to `destination`.

        Args:
            destination: Exact `0600` file path where the verified `.tar.gz` is written.
            expected_node: Target node id requested by the admin; must match `NodeIdentity.read()`.
            home: Optional home directory override for tests.
            extra_secrets: Additional literal secrets to scrub and assert absent.
            exclude_dir: Optional directory (such as the active job folder) to skip during log scan.
            content_records: Names of `ragon content-debug` records to add. They hold what the user
                asked and the answers, so only the user names them, one by one: no job, setting or
                log level fills this in.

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

        record_entries, record_redacted = cls._collect_content_records(
            content_records, home, redactor=redactor, extra_secrets=secrets_tuple
        )
        entries, redacted_count = cls._collect_entries(
            own_node,
            base_home,
            redactor=redactor,
            extra_secrets=secrets_tuple,
            exclude_dir=exclude_dir or destination.parent,
            reserved=RESERVED_HEADER_ENTRIES + len(record_entries),
        )
        entries.extend(record_entries)
        redacted_count += record_redacted
        archive_bytes = cls._pack_entries(entries, extra_secrets=secrets_tuple)
        cls._write_atomic_private(destination, archive_bytes)
        try:
            verified = cls.verify_archive(destination, extra_secrets=secrets_tuple)
        except Exception:
            destination.unlink(missing_ok=True)
            raise

        safe_node = re.sub(r"[^A-Za-z0-9._-]", "_", own_node)[:SAFE_NODE_MAX_CHARS] or "node"
        stamp = datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")
        return {
            "node": own_node,
            "fileName": f"ragon-support-{safe_node}-{stamp}.tar.gz",
            "byteSize": int(verified["byteSize"]),
            "sha256": str(verified["sha256"]),
            "entryCount": int(verified["entryCount"]),
            "redactedCount": redacted_count,
        }

    @classmethod
    def _read_node_id(cls, base_home: Path) -> str:
        path = base_home / ".config" / "dreamference" / "node-id"
        raw = cls._tail_utf8_if_safe(path, SAFE_NODE_MAX_CHARS * MIN_LITERAL_SECRET_LEN)
        return raw.strip() if raw is not None else ""

    @classmethod
    def _collect_content_records(
        cls,
        names: Sequence[str],
        home: Path | None,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
    ) -> tuple[list[tuple[str, str]], int]:
        """The named records of the texts of turns; one that cannot be added fails the bundle."""
        if not names:
            return [], 0
        from dreamference.runner.codex_installer import CodexInstaller

        wanted = tuple(dict.fromkeys(names))
        if len(wanted) > MAX_CONTENT_RECORDS:
            raise SupportBundleError(f"A bundle takes at most {MAX_CONTENT_RECORDS} records.")
        ragon_home = home / ".ragon" if home is not None else Path(CodexInstaller.home_dir())
        directory = ragon_home / CONTENT_DEBUG_DIR
        base = home if home is not None else Path.home()
        if not ragon_home.is_relative_to(base):
            base = ragon_home.parent
        entries: list[tuple[str, str]] = []
        redacted = 0
        for name in wanted:
            path = directory / f"{name}.jsonl"
            if (
                not CONTENT_RECORD_RE.fullmatch(name)
                or not cls._reached_without_link(directory, base)
                or not cls._lies_below(path, directory)
                or not path.is_file()
            ):
                raise SupportBundleError(f"No content-debug record {name!r}.")
            raw = cls._tail_utf8_if_safe(path, MAX_MEMBER_BYTES)
            clean, count = cls.redact_text(
                raw or "", redactor=redactor, extra_secrets=extra_secrets
            )
            clean = cls._trim_to_member_cap(clean)
            if not clean.strip():
                raise SupportBundleError(f"The content-debug record {name} does not fit a bundle.")
            entries.append((f"{CONTENT_RECORDS_ARCHIVE_ROOT}/{name}.jsonl", clean))
            redacted += count
        return entries, redacted

    @staticmethod
    def _reached_without_link(path: Path, base: Path) -> bool:
        """Whether no step of `path` below `base` is a link; `base` itself may be one."""
        step = base
        for part in path.relative_to(base).parts:
            step = step / part
            if is_link(step):
                return False
        return True

    @staticmethod
    def _lies_below(path: Path, folder: Path) -> bool:
        """Whether `path` is the entry of that name in `folder`, and no link leads elsewhere."""
        try:
            return not is_link(path) and path.resolve(strict=True).parent == folder.resolve()
        except (OSError, RuntimeError):
            return False

    @classmethod
    def _collect_entries(
        cls,
        node_id: str,
        base_home: Path,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        exclude_dir: Path,
        reserved: int = RESERVED_HEADER_ENTRIES,
    ) -> tuple[list[tuple[str, str]], int]:
        entries: list[tuple[str, str]] = []
        redacted_total = 0

        versions_raw = json.dumps(cls._collect_versions(node_id, base_home), sort_keys=True)
        versions_clean, count = cls.scrub_json_text(
            versions_raw, redactor=redactor, extra_secrets=extra_secrets
        )
        entries.append(("versions.json", versions_clean))
        redacted_total += count

        checks_raw = json.dumps(cls._collect_host_checks(), sort_keys=True)
        checks_clean, count = cls.scrub_json_text(
            checks_raw, redactor=redactor, extra_secrets=extra_secrets
        )
        entries.append(("host-checks.json", checks_clean))
        redacted_total += count

        cfg_dir = base_home / ".config" / "dreamference"
        for file_name, is_toml in (("config.toml", True), ("node-advertise.json", False)):
            if not cls._reached_without_link(cfg_dir / file_name, base_home):
                continue
            entry = cls._collect_grammar_file(
                cfg_dir / file_name,
                MAX_FILE_BYTES,
                is_toml=is_toml,
                redactor=redactor,
                extra_secrets=extra_secrets,
            )
            if entry is not None:
                entries.append((f"config/{file_name}", entry[0]))
                redacted_total += entry[1]

        log_entries, log_redacted, limits_reached = cls._collect_logs(
            base_home,
            redactor=redactor,
            extra_secrets=extra_secrets,
            exclude_dir=exclude_dir,
            reserved=reserved + 1,
        )
        entries.extend(log_entries)
        if limits_reached:
            entries.append(("log-collection.json", '{"limits_reached": true}\n'))
        redacted_total += log_redacted
        return entries, redacted_total

    @classmethod
    def _collect_grammar_file(
        cls,
        path: Path,
        max_bytes: int,
        *,
        is_toml: bool,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
    ) -> tuple[str, int] | None:
        loaded = cls._read_tail_bytes(path, max_bytes)
        if loaded is None:
            return None
        raw_bytes, truncated = loaded
        if NUL_BYTE in raw_bytes or not raw_bytes.strip():
            return None
        if truncated:
            return cls._finalize_redacted_text(f"{SECRET_MARKER}\n", 1, extra_secrets=extra_secrets)
        try:
            text = raw_bytes.decode("utf-8")
        except UnicodeDecodeError:
            return cls._finalize_redacted_text(f"{SECRET_MARKER}\n", 1, extra_secrets=extra_secrets)
        if is_toml:
            return cls.scrub_toml_text(text, redactor=redactor, extra_secrets=extra_secrets)
        return cls.scrub_json_text(text, redactor=redactor, extra_secrets=extra_secrets)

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
        return (
            first[0][:MAX_VERSION_LINE_CHARS] if first and completed.returncode == 0 else "present"
        )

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
        reserved: int,
    ) -> tuple[list[tuple[str, str]], int, bool]:
        roots = (
            ("state", base_home / ".local" / "state" / "dreamference"),
            ("cache", base_home / ".cache" / "dreamference" / "logs"),
        )
        collected: list[tuple[str, str]] = []
        budget = 0
        redacted = 0
        excluded = exclude_dir.resolve() if exclude_dir.exists() else exclude_dir
        content_free = cls._content_free(base_home)
        safe_roots = [
            (prefix, root) for prefix, root in roots if cls._reached_without_link(root, base_home)
        ]
        candidates = (
            (prefix, file_path, arc_rel)
            for components in ((True,) if content_free else (True, False))
            for prefix, root in safe_roots
            for file_path, arc_rel in cls._iter_safe_log_files(
                root, excluded, components=components
            )
        )

        limits_reached = False
        for index, (prefix, file_path, arc_rel) in enumerate(candidates):
            if (
                index >= MAX_ARCHIVE_ENTRIES
                or len(collected) >= MAX_ARCHIVE_ENTRIES - reserved
                or budget >= MAX_TOTAL_RAW_BYTES
            ):
                return collected, redacted, True
            cap = min(MAX_FILE_BYTES, MAX_TOTAL_RAW_BYTES - budget)
            if cap < MAX_FILE_BYTES:
                with contextlib.suppress(OSError):
                    info = file_path.lstat()
                    limits_reached |= stat.S_ISREG(info.st_mode) and info.st_size > cap
            entry = cls._collect_single_log(
                file_path,
                cap,
                redactor=redactor,
                extra_secrets=extra_secrets,
                content_free_as=file_path.name.split(".", 1)[0] if content_free else None,
            )
            if entry is None:
                continue
            scrubbed, count, raw_used = entry
            budget += raw_used
            collected.append((f"logs/{prefix}/{arc_rel}", scrubbed))
            redacted += count
        return collected, redacted, limits_reached

    @staticmethod
    def _content_free(base_home: Path) -> bool:
        """Whether `[features] telemetry` is on: a log's text then stays out (OBSERVABILITY O4)."""
        from dreamference.config.setup_logging import telemetry_enabled

        if base_home == Path.home():
            return telemetry_enabled()
        return telemetry_enabled({"CODEX_HOME": str(base_home / ".ragon")})

    @staticmethod
    def _is_component_log(relative: str, component: str) -> bool:
        """Whether the name says which component wrote the file, and says nothing else."""
        from dreamference.config.log_content_guard import COMPONENTS

        named = re.fullmatch(r"(?:logs/)?([a-z-]+)(?:\.[0-9]+)?\.log", relative)
        return named is not None and component in COMPONENTS

    @staticmethod
    def _content_free_lines(raw: str, component: str) -> str:
        """Keep the component's own lines that hold no text from outside, and count the others.

        A file may be older than the switch, and a program's output may have gone straight to it.
        """
        from dreamference.config.log_content_guard import LogContentGuard
        from dreamference.config.log_line_formatter import LogLineFormatter

        lines = raw.splitlines()
        kept = [
            line
            for line in lines
            if LogContentGuard.allows(line) and line.split(" ", 2)[1] == component
        ]
        if left_out := len(lines) - len(kept):
            at = LogLineFormatter.timestamp(datetime.now(UTC).timestamp())
            kept.append(f"{at} {component} WARN log lines left out reason=content count={left_out}")
        return "\n".join(kept) + "\n"

    @classmethod
    def _collect_single_log(
        cls,
        file_path: Path,
        cap: int,
        *,
        redactor: LogRedactor,
        extra_secrets: Sequence[str],
        content_free_as: str | None = None,
    ) -> tuple[str, int, int] | None:
        if file_path.suffix.lower() == JSON_SUFFIX:
            json_entry = cls._collect_grammar_file(
                file_path,
                cap,
                is_toml=False,
                redactor=redactor,
                extra_secrets=extra_secrets,
            )
            if json_entry is None:
                return None
            scrubbed, count = json_entry
            return scrubbed, count, len(scrubbed.encode("utf-8"))

        raw = cls._tail_utf8_if_safe(file_path, cap)
        if raw is None or not raw.strip():
            return None
        raw_used = len(raw.encode("utf-8"))
        if content_free_as is not None:
            raw = cls._content_free_lines(raw, content_free_as)
        scrubbed, count = cls.redact_text(raw, redactor=redactor, extra_secrets=extra_secrets)
        scrubbed = cls._trim_to_member_cap(scrubbed)
        if not scrubbed.strip():
            return None
        return scrubbed, count, raw_used

    @classmethod
    def _iter_safe_log_files(
        cls, root: Path, excluded: Path, *, components: bool
    ) -> Iterator[tuple[Path, str]]:
        if is_link(root) or not root.is_dir():
            return
        stack: list[tuple[Path, tuple[str, ...]]] = [(root, ())]
        while stack:
            current, parts = stack.pop()
            yield from cls._scan_log_dir(current, parts, excluded, stack, components=components)

    @classmethod
    def _scan_log_dir(
        cls,
        current: Path,
        parts: tuple[str, ...],
        excluded: Path,
        stack: list[tuple[Path, tuple[str, ...]]],
        *,
        components: bool,
    ) -> Iterator[tuple[Path, str]]:
        try:
            children = sorted(current.iterdir(), key=lambda item: item.name)
        except OSError:
            return
        for child in children:
            if not cls._lies_below(child, current):
                continue
            if child.is_dir():
                relevant = not components or (not parts and child.name == LOGS_ARCHIVE_ROOT)
                if relevant and cls._allow_dir(child, parts, excluded):
                    stack.append((child, (*parts, child.name)))
                continue
            if not child.is_file() or not cls._allow_log_file(child):
                continue
            if not cls._has_one_name(child):
                continue
            relative = "/".join((*parts, child.name))
            component = child.name.split(".", 1)[0]
            if cls._is_component_log(relative, component) == components:
                yield child, relative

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
    def _has_one_name(path: Path) -> bool:
        """A hard link may be a second name of a file in a folder that is left out."""
        try:
            return path.stat(follow_symlinks=False).st_nlink == 1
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
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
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
        flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_BINARY", 0)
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
                piece = os.read(fd, min(READ_CHUNK_BYTES, remaining))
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
        active = cls._default_redactor()
        buffer = io.BytesIO()
        with (
            gzip.GzipFile(filename="", mode="wb", fileobj=buffer, mtime=0) as gz_stream,
            tarfile.open(mode="w", fileobj=gz_stream, format=tarfile.PAX_FORMAT) as archive,
        ):
            for arc_name, content in entries:
                safe_arc = arc_name.strip("/")
                cls._verify_entry_by_name(
                    safe_arc, content, redactor=active, extra_secrets=extra_secrets
                )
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
