"""Make, check and install our checked copy of the redistributable plugins (F13, #7274).

The weekly/pin-change workflow runs ``make`` and ``check`` on ``main`` and uploads ``plugins-copy``
(``plugins-mirror.tar.zst``, ``plugins-mirror.tar.zst.sha256`` and ``copy.json``). A release build
verifies the host's run receipt alongside the downloaded ``plugins-copy`` directory via ``install``
offline before placing ``plugins-mirror.tar.zst`` into ``dist/``. Any missing, stale, future-dated,
damaged or unproven copy stops with ``own copy``.
"""

from __future__ import annotations

import argparse
import fcntl
import gzip
import io
import ipaddress
import json
import os
import re
import shutil
import stat
import sys
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Any, Final

SCRIPT_DIR: Final = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:  # pragma: no cover
    sys.path.insert(0, str(SCRIPT_DIR))

import plugin_mirror as mirror  # noqa: E402

DEFAULT_LIMITS: Final = mirror.Limits()
SUM_NAME: Final = f"{mirror.ARCHIVE_NAME}.sha256"
META_NAME: Final = "copy.json"
LOCK_NAME: Final = ".make.lock"
STAGE_PREFIX: Final = ".stage-"
WORKFLOW_PATH: Final = ".github/workflows/plugin-copy.yml"
MAX_AGE: Final = timedelta(days=30)
RECEIPT_LIMIT: Final = 1024 * 1024
SUM_LIMIT: Final = 4096
COMMIT_RE: Final = re.compile(r"[0-9a-f]{40}")
HEX64_RE: Final = re.compile(r"[0-9a-fA-F]{64}")
LICENCE_SPLIT_RE: Final = re.compile(r"\s+(?:AND|OR|WITH)\s+|[,/]")
TRUSTED_EVENTS: Final = frozenset({"push", "schedule", "workflow_dispatch"})
MARKETPLACE_PATHS: Final = frozenset(
    {".agents/plugins/marketplace.json", ".agents/plugins/api_marketplace.json"}
)


class CopyError(Exception):
    """A failed make, check or install gate (always reported with ``own copy``)."""


def _require(condition: bool, reason: str) -> None:
    if not condition:
        raise CopyError(reason)


class _OnceAction(argparse.Action):
    """Refuse repeated command-line options instead of silently taking the last value."""

    def __call__(
        self,
        parser: argparse.ArgumentParser,
        namespace: argparse.Namespace,
        values: object,
        option_string: str | None = None,
    ) -> None:
        if getattr(namespace, self.dest, None) is not None:
            parser.error(f"duplicate option {option_string or self.dest}")
        setattr(namespace, self.dest, values)


def _load_json(raw: str | bytes, label: str) -> Any:
    """Parse JSON while refusing repeated object keys."""

    def no_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
        out: dict[str, Any] = {}
        for key, value in pairs:
            _require(key not in out, f"duplicate key {key!r} in {label}")
            out[key] = value
        return out

    try:
        text = raw.decode("utf-8") if isinstance(raw, bytes) else raw
        return json.loads(text, object_pairs_hook=no_duplicates)
    except (UnicodeDecodeError, ValueError, RecursionError) as error:
        raise CopyError(f"invalid JSON in {label}: {error}") from error


def _parse_utc(value: str, label: str) -> datetime:
    """Parse an explicit UTC ISO-8601 timestamp."""
    _require(isinstance(value, str) and bool(value.strip()), f"missing {label} timestamp")
    normalized = value.strip()
    if normalized.endswith("Z"):
        normalized = f"{normalized[:-1]}+00:00"
    try:
        parsed = datetime.fromisoformat(normalized)
    except ValueError as error:
        raise CopyError(f"invalid {label} timestamp {value!r}") from error
    _require(parsed.tzinfo is not None, f"{label} timestamp {value!r} lacks a UTC offset")
    return parsed.astimezone(UTC)


def _format_utc(moment: datetime) -> str:
    return moment.astimezone(UTC).isoformat().replace("+00:00", "Z")


def _read_regular_bytes(path: Path, limit: int, missing_label: str) -> bytes:
    """Read a regular non-symlink file once, bounded to ``limit`` bytes."""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    try:
        fd = os.open(path, flags)
    except FileNotFoundError as error:
        raise CopyError(f"{missing_label} is missing") from error
    except OSError as error:
        raise CopyError(f"cannot open {missing_label}: {error.strerror or 'refused'}") from error
    with os.fdopen(fd, "rb") as handle:
        st = os.fstat(handle.fileno())
        _require(stat.S_ISREG(st.st_mode), f"{missing_label} is not a regular file")
        _require(st.st_size <= limit, f"{missing_label} exceeds the {limit} byte limit")
        try:
            return mirror.read_limited(handle, limit, st.st_size)
        except mirror.MirrorError as error:
            raise CopyError(f"{missing_label}: {error}") from error


def _is_loopback_origin(parts: urllib.parse.SplitResult) -> bool:
    host = (parts.hostname or "").lower()
    try:
        port = parts.port
        loopback = host == "localhost" or ipaddress.ip_address(host).is_loopback
    except ValueError:
        return False
    return (
        parts.scheme in {"http", "https"}
        and loopback
        and port is not None
        and parts.username is None
        and parts.password is None
        and not parts.query
        and not parts.fragment
        and parts.path in {"", "/"}
    )


def _build_transport(source_base_url: str | None) -> mirror.Transport:
    """Return the HTTPS transport or a loopback-only test override sharing ``checked_fetch``."""
    if source_base_url is None:
        return mirror.http_transport
    parts = urllib.parse.urlsplit(source_base_url)
    _require(
        _is_loopback_origin(parts), "--source-base-url must be a plain loopback http(s) origin"
    )
    prefix = f"{parts.scheme}://{parts.netloc}"
    opener = urllib.request.OpenerDirector()
    for handler in (
        urllib.request.HTTPHandler(),
        urllib.request.HTTPSHandler(),
        mirror._NoRedirect(),
        urllib.request.HTTPDefaultErrorHandler(),
        urllib.request.HTTPErrorProcessor(),
    ):
        opener.add_handler(handler)

    def loopback_transport(url: str) -> mirror.Response:
        mirror.check_url(url)
        upstream_parts = urllib.parse.urlsplit(url)
        request = urllib.request.Request(
            f"{prefix}{upstream_parts.path}",
            headers={"User-Agent": "ragon-plugin-copy"},
        )
        try:
            answer = opener.open(request, timeout=60)
        except urllib.error.HTTPError as error:
            if 300 <= error.code < 400:
                return mirror.Response(error.code, error, error.headers.get("Location"))
            return mirror.Response(error.code, error, retry_after=error.headers.get("Retry-After"))
        length = answer.headers.get("Content-Length")
        return mirror.Response(
            answer.status,
            answer,
            None,
            int(length) if length and length.isdigit() else None,
        )

    return loopback_transport


def _check_tar_safety(raw_gz: bytes, max_members: int, byte_limit: int) -> list[tuple[str, bytes]]:
    """Inspect a ``.tar.gz`` in memory as foreign data and return ``(rel_path, bytes)`` for marketplaces."""
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(raw_gz), mode="rb") as gz:
            tar_bytes = mirror.read_limited(gz, byte_limit)
    except (OSError, EOFError, mirror.MirrorError) as error:
        raise CopyError(f"cannot decompress archive: {error}") from error
    header_count = 0

    class CountedHeader(tarfile.TarInfo):
        def __init__(self, name: str = "") -> None:
            nonlocal header_count
            header_count += 1
            _require(header_count <= max_members, "archive exceeds the member count limit")
            super().__init__(name)

    marketplaces: list[tuple[str, bytes]] = []
    try:
        with tarfile.open(fileobj=io.BytesIO(tar_bytes), mode="r:", tarinfo=CountedHeader) as tar:
            for member in tar:
                raw_name = member.name
                trimmed = raw_name.rstrip("/")
                parts = trimmed.split("/") if trimmed else []
                safe_path = (
                    bool(raw_name)
                    and not raw_name.startswith("/")
                    and "\x00" not in raw_name
                    and "\\" not in raw_name
                    and bool(parts)
                    and ":" not in parts[0]
                    and not any(part in {"", ".", ".."} for part in parts)
                )
                _require(safe_path, f"unsafe archive member {raw_name!r}")
                safe_kind = not (
                    member.issym() or member.islnk() or member.isdev() or member.isfifo()
                ) and (member.isfile() or member.isdir())
                _require(safe_kind, f"unsupported archive member {raw_name!r}")
                if member.isfile() and len(parts) >= 2:
                    rel = "/".join(parts[1:])
                    if rel in MARKETPLACE_PATHS:
                        extracted = tar.extractfile(member)
                        _require(extracted is not None, f"cannot read archive member {rel!r}")
                        assert extracted is not None
                        marketplaces.append((rel, mirror.read_limited(extracted, byte_limit)))
    except (tarfile.TarError, mirror.MirrorError) as error:
        raise CopyError(f"invalid tar archive: {error}") from error
    return marketplaces


def _extract_upstream(
    raw: bytes, limits: mirror.Limits
) -> tuple[
    dict[str, dict[str, Any]], dict[str, list[Any]], dict[str, dict[str, tuple[bytes, int]]]
]:
    """Unpack the upstream ``.tar.gz`` in memory and enforce unique marketplace entries."""
    marketplaces_raw = _check_tar_safety(raw, limits.upstream_members, limits.total_bytes)
    try:
        marketplace_by_name, plugins_files = mirror._extract_upstream_tarball(raw, limits)
    except mirror.MirrorError as error:
        raise CopyError(str(error)) from error

    marketplace_licences: dict[str, list[Any]] = {}
    for rel, mp_bytes in reversed(marketplaces_raw):
        mp = _load_json(mp_bytes, rel)
        _require(isinstance(mp, dict), f"{rel} must be a JSON object")
        plugins = mp.get("plugins", [])
        _require(
            isinstance(plugins, list) and len(plugins) <= limits.plugins,
            f"{rel} has an invalid plugins list",
        )
        seen_names: set[str] = set()
        for item in plugins:
            _require(
                isinstance(item, dict) and isinstance(item.get("name"), str),
                f"{rel} contains an unnamed plugin entry",
            )
            item_name = item["name"]
            _require(item_name not in seen_names, f"duplicate marketplace plugin {item_name!r}")
            seen_names.add(item_name)
            if item.get("license") is not None:
                marketplace_licences.setdefault(item_name, []).append(item["license"])
    return marketplace_by_name, marketplace_licences, plugins_files


def _resolve_licence(
    name: str,
    tree: dict[str, tuple[bytes, int]],
    mp_licences: list[Any],
) -> tuple[str | None, str | None]:
    """Return ``(licence, None)`` when redistributable, else ``(None, reason)`` naming the plugin."""
    manifest_entry = tree.get(".codex-plugin/plugin.json")
    if manifest_entry is None:
        return None, f"dropped {name}: missing .codex-plugin/plugin.json"
    doc = _load_json(manifest_entry[0], f"{name}/.codex-plugin/plugin.json")
    _require(isinstance(doc, dict), f"{name}: .codex-plugin/plugin.json must be an object")
    tokens: set[str] = set()
    for raw in (doc.get("license"), *mp_licences):
        if raw is None:
            continue
        values = raw if isinstance(raw, list) else [raw]
        if not values or not all(isinstance(part, str) for part in values):
            return None, f"dropped {name}: missing or invalid licence"
        for part in values:
            tokens.update(
                tok.strip() for tok in LICENCE_SPLIT_RE.split(part.strip()) if tok.strip()
            )
    if not tokens:
        return None, f"dropped {name}: missing licence"
    if len(tokens) > 1:
        return None, f"dropped {name}: differing licences ({', '.join(sorted(tokens))})"
    [licence] = tuple(tokens)
    if licence not in mirror.REDISTRIBUTABLE:
        return None, f"dropped {name}: licence {licence} does not allow redistribution"
    return licence, None


def _load_validated_pins(
    pins_path: Path, limits: mirror.Limits
) -> tuple[dict[str, Any], str, str, str, frozenset[str], dict[str, dict[str, str]]]:
    pins = _load_json(
        _read_regular_bytes(pins_path, limits.catalogue_bytes, "pins file"), "pins file"
    )
    try:
        pinned_date, commit, tarball_url, allowed_hosts, expected = mirror._validate_pins_document(
            pins, limits
        )
    except mirror.MirrorError as error:
        raise CopyError(str(error)) from error
    return pins, pinned_date, commit, tarball_url, allowed_hosts, expected


def _clean_stale_stages(copy_dir: Path) -> None:
    for child in copy_dir.iterdir():
        if child.name.startswith(STAGE_PREFIX):
            shutil.rmtree(child, ignore_errors=True)


def _publish_staged(pairs: list[tuple[Path, Path]], clear_first: tuple[Path, ...] = ()) -> None:
    for staged, _target in pairs:
        with staged.open("rb") as handle:
            os.fsync(handle.fileno())
    for path in clear_first:
        path.unlink(missing_ok=True)
    for staged, target in pairs:
        target.unlink(missing_ok=True)
        staged.replace(target)


def _copy_metadata(manifest: dict[str, Any], archive_sha: str) -> bytes:
    metadata = {
        "schema": manifest["schema"],
        "created_at": manifest["created_at"],
        "upstream_commit": manifest["upstream_commit"],
        "archive_sha256": archive_sha,
        "plugins": [
            {key: entry[key] for key in ("name", "version", "license", "sha256")}
            for entry in manifest["plugins"]
        ],
    }
    return (json.dumps(metadata, indent=2, sort_keys=True) + "\n").encode("utf-8")


def make_copy(
    pins_path: Path,
    copy_dir: Path,
    now_dt: datetime,
    source_base_url: str | None = None,
    limits: mirror.Limits = DEFAULT_LIMITS,
) -> None:
    """Fetch the pinned upstream commit, pack redistributable plugins and publish ``plugins-copy``."""
    pins, pinned_date, commit, tarball_url, allowed_hosts, expected = _load_validated_pins(
        pins_path, limits
    )
    transport = _build_transport(source_base_url)
    _require(not copy_dir.is_symlink(), "copy directory must not be a symbolic link")
    copy_dir.mkdir(parents=True, exist_ok=True)
    lock_fd = os.open(
        copy_dir / LOCK_NAME, os.O_CREAT | os.O_RDWR | getattr(os, "O_NOFOLLOW", 0), 0o600
    )
    with os.fdopen(lock_fd, "r+b") as lock_handle:
        try:
            fcntl.flock(lock_handle.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise CopyError("copy directory is busy") from error
        _clean_stale_stages(copy_dir)
        host = urllib.parse.urlsplit(tarball_url).hostname or "upstream"
        try:
            raw = mirror.checked_fetch(tarball_url, transport, allowed_hosts, limits.total_bytes)
        except (mirror.MirrorError, OSError) as error:
            raise CopyError(f"upstream fetch from {host} failed: {type(error).__name__}") from error
        try:
            _require(
                mirror.sha256(raw) == pins["upstream_tarball_sha256"].lower(),
                "upstream archive does not match upstream_tarball_sha256",
            )
            marketplace_by_name, marketplace_licences, plugins_files = _extract_upstream(
                raw, limits
            )
        finally:
            raw = b""
        _require(len(plugins_files) <= limits.plugins, "upstream archive exceeds plugin limit")

        files: dict[str, bytes] = {}
        manifest_entries: list[dict[str, Any]] = []
        catalogue_entries: list[dict[str, Any]] = []
        total = 0
        for name in sorted(plugins_files):
            if not mirror._safe_name(name):
                sys.stderr.write(f"plugin copy: dropped {name!r}: unusable plugin name\n")
                continue
            tree = plugins_files[name]
            licence, dropped = _resolve_licence(name, tree, marketplace_licences.get(name, []))
            if dropped is not None or licence is None:
                sys.stderr.write(f"plugin copy: {dropped}\n")
                continue
            _require(name in expected, f"redistributable plugin {name} is missing from pin file")
            try:
                version, _, meta = mirror._extract_plugin_catalogue_fields(
                    name, tree, marketplace_by_name.get(name)
                )
            except mirror.MirrorError as error:
                raise CopyError(str(error)) from error
            bundle = mirror._pack_plugin_bundle(tree)
            _require(
                len(bundle) <= limits.source_bytes and total + len(bundle) <= limits.total_bytes,
                f"{name}: packed bundle exceeds size limits",
            )
            bundle_sha = mirror.sha256(bundle)
            pin = expected[name]
            _require(bundle_sha == pin["sha256"], f"{name}: bundle sha256 mismatch with pin")
            _require(
                version == pin["version"] and licence == pin["license"],
                f"{name}: version or licence differs from pin file",
            )
            total += len(bundle)
            rel_path = f"plugins/{name}/source.tar.gz"
            files[rel_path] = bundle
            entry = {
                "name": name,
                "version": version,
                "license": licence,
                "path": rel_path,
                "sha256": bundle_sha,
            }
            manifest_entries.append(entry)
            catalogue_entries.append({**entry, "source_path": rel_path, **meta})

        missing = sorted(set(expected) - {entry["name"] for entry in manifest_entries})
        _require(not missing, f"pinned plugins missing from upstream: {', '.join(missing)}")

        files[mirror.CATALOGUE_NAME] = (
            json.dumps(
                {"schema": mirror.SCHEMA, "plugins": catalogue_entries},
                indent=2,
                sort_keys=True,
            ).encode("utf-8")
            + b"\n"
        )
        manifest = {
            "schema": mirror.SCHEMA,
            "created_at": _format_utc(now_dt),
            "pinned_date": pinned_date,
            "upstream_commit": commit,
            "catalogue_sha256": pins["upstream_tarball_sha256"].lower(),
            "plugins": manifest_entries,
            "files": {path: mirror.sha256(body) for path, body in sorted(files.items())},
        }
        stage_dir = Path(tempfile.mkdtemp(prefix=STAGE_PREFIX, dir=copy_dir))
        try:
            staged_archive = stage_dir / mirror.ARCHIVE_NAME
            mirror.write_archive(manifest, files, staged_archive)
            problems = mirror.verify(staged_archive, limits)
            _require(not problems, "; ".join(problems))
            archive_sha = mirror.sha256(
                _read_regular_bytes(staged_archive, limits.total_bytes, "staged archive")
            )
            staged_sum = stage_dir / SUM_NAME
            staged_sum.write_text(f"{archive_sha}  {mirror.ARCHIVE_NAME}\n", encoding="utf-8")
            staged_meta = stage_dir / META_NAME
            staged_meta.write_bytes(_copy_metadata(manifest, archive_sha))
            _publish_staged(
                [
                    (staged_archive, copy_dir / mirror.ARCHIVE_NAME),
                    (staged_sum, copy_dir / SUM_NAME),
                    (staged_meta, copy_dir / META_NAME),
                ],
                clear_first=(copy_dir / META_NAME, copy_dir / SUM_NAME),
            )
        finally:
            shutil.rmtree(stage_dir, ignore_errors=True)


def check_copy(
    pins_path: Path,
    copy_dir: Path,
    now_dt: datetime,
    limits: mirror.Limits = DEFAULT_LIMITS,
) -> bytes:
    """Verify ``copy_dir`` offline against ``pins_path`` and age bounds; return verified archive bytes."""
    _, _, expected_commit, _, _, expected_plugins = _load_validated_pins(pins_path, limits)
    _require(copy_dir.is_dir() and not copy_dir.is_symlink(), "copy directory is missing")
    archive_bytes = _read_regular_bytes(
        copy_dir / mirror.ARCHIVE_NAME, limits.total_bytes, "archive"
    )
    meta_bytes = _read_regular_bytes(
        copy_dir / META_NAME, limits.catalogue_bytes, "copy.json metadata"
    )
    meta = _load_json(meta_bytes, "copy.json metadata")
    sum_bytes = _read_regular_bytes(copy_dir / SUM_NAME, SUM_LIMIT, "sha256 sum file")
    try:
        sum_text = sum_bytes.decode("ascii").rstrip("\r\n")
    except UnicodeDecodeError as error:
        raise CopyError("sha256 sum file must contain ASCII") from error
    _require(
        isinstance(meta, dict),
        "copy.json metadata is malformed",
    )

    _require(
        bool(sum_text) and "\n" not in sum_text and "\r" not in sum_text,
        "sha256 sum file must hold one record",
    )
    sum_parts = sum_text.split()
    _require(len(sum_parts) == 2, "sha256 sum file record is malformed")
    recorded_sum, recorded_name = sum_parts
    _require(
        recorded_name == mirror.ARCHIVE_NAME,
        f"sum file names {recorded_name!r} instead of {mirror.ARCHIVE_NAME}",
    )
    actual_sum = mirror.sha256(archive_bytes)
    _require(
        bool(HEX64_RE.fullmatch(recorded_sum)) and recorded_sum.lower() == actual_sum,
        "outer archive sha256 sum mismatch",
    )
    _require(
        meta.get("archive_sha256", actual_sum) == actual_sum,
        "copy.json archive sha256 sum mismatch",
    )

    with tempfile.TemporaryDirectory(prefix="plugin-copy-verify-") as check_root:
        private_archive = Path(check_root) / mirror.ARCHIVE_NAME
        private_archive.write_bytes(archive_bytes)
        problems = mirror.verify(private_archive, limits)
        _require(not problems, f"archive verification sum check failed: {'; '.join(problems)}")
        members = mirror.read_archive(private_archive, limits)

    manifest = _load_json(members[mirror.MANIFEST_NAME], "manifest.json")
    catalogue = _load_json(members[mirror.CATALOGUE_NAME], "catalogue.json")
    _require(
        meta.get("upstream_commit") == expected_commit
        and manifest.get("upstream_commit") == expected_commit,
        "upstream commit pin mismatch",
    )
    seen_plugins: set[str] = set()
    for plugin in manifest["plugins"]:
        name = plugin.get("name")
        licence = plugin.get("license")
        rel_path = plugin.get("path")
        _require(isinstance(name, str) and name not in seen_plugins, f"duplicate plugin {name!r}")
        seen_plugins.add(name)
        _require(
            isinstance(licence, str) and licence in mirror.REDISTRIBUTABLE,
            f"plugin {name} licence {licence!r} is not redistributable",
        )
        _require(
            rel_path == f"plugins/{name}/source.tar.gz" and name in expected_plugins,
            f"plugin {name} pin or path mismatch",
        )
        pin = expected_plugins[name]
        _require(
            mirror.sha256(members[rel_path]) == pin["sha256"],
            f"plugin {name} bundle sum differs from pin",
        )
        _require(
            plugin.get("version") == pin["version"] and licence == pin["license"],
            f"plugin {name} pin metadata differs",
        )
        _check_tar_safety(members[rel_path], limits.members, limits.source_bytes)

    _require(isinstance(catalogue, dict), "archive catalogue must be an object")
    cat_plugins = catalogue.get("plugins")
    _require(isinstance(cat_plugins, list), "archive catalogue plugins must be a list")
    cat_names = [item.get("name") for item in cat_plugins if isinstance(item, dict)]
    _require(
        seen_plugins == set(expected_plugins)
        and all(isinstance(name, str) for name in cat_names)
        and len(cat_names) == len(cat_plugins) == len(set(cat_names))
        and set(cat_names) == seen_plugins,
        "archive plugin set differs from pin file",
    )
    created_dt = _parse_utc(manifest.get("created_at", ""), "archive copy metadata created_at")
    _require(
        meta_bytes == _copy_metadata(manifest, actual_sum),
        "copy.json metadata differs from archive",
    )
    _require(now_dt >= created_dt, "copy timestamp is in the future")
    _require(now_dt - created_dt <= MAX_AGE, "copy is older than 30 days (too old)")
    return archive_bytes


def _agreed_field(doc: dict[str, Any], keys: tuple[str, ...]) -> str | None:
    vals = [doc[key] for key in keys if key in doc]
    return vals[0] if vals and all(isinstance(v, str) and v == vals[0] for v in vals) else None


def _same_repository(receipt: dict[str, Any]) -> bool:
    if "repository" not in receipt and "head_repository" not in receipt:
        return True
    repo, head_repo = receipt.get("repository"), receipt.get("head_repository")
    return (
        isinstance(repo, dict)
        and isinstance(head_repo, dict)
        and all(
            bool(repo.get(key)) and repo.get(key) == head_repo.get(key)
            for key in ("id", "full_name")
            if key in repo or key in head_repo
        )
    )


def check_run_receipt(receipt_path: Path, copy_dir: Path) -> None:
    """Verify the caller-supplied host receipt proving the run that built the copy."""
    _require(
        not receipt_path.resolve().is_relative_to(copy_dir.resolve()),
        "run receipt must come from outside copy-dir",
    )
    receipt = _load_json(
        _read_regular_bytes(receipt_path, RECEIPT_LIMIT, "run receipt"), "run receipt"
    )
    _require(isinstance(receipt, dict), "run receipt must be a JSON object")
    _require(receipt.get("head_branch") == "main", "run receipt head_branch must be main")
    _require(receipt.get("conclusion") == "success", "run receipt conclusion must be success")
    event = receipt.get("event", "schedule")
    _require(
        receipt.get("status", "completed") == "completed"
        and isinstance(event, str)
        and event in TRUSTED_EVENTS
        and _same_repository(receipt),
        "run receipt status, event or repository is not trusted",
    )
    workflow_ref = _agreed_field(receipt, ("path", "workflow_file", "workflow"))
    _require(
        workflow_ref in {WORKFLOW_PATH, f"{WORKFLOW_PATH}@refs/heads/main"},
        f"run receipt workflow path must be {WORKFLOW_PATH}",
    )
    run_commit = _agreed_field(receipt, ("head_sha", "commit"))
    _require(
        isinstance(run_commit, str) and bool(COMMIT_RE.fullmatch(run_commit)),
        "run receipt head_sha commit must be 40-hex",
    )


def install_copy(
    pins_path: Path,
    copy_dir: Path,
    receipt_path: Path,
    out_dir: Path,
    now_dt: datetime,
    limits: mirror.Limits = DEFAULT_LIMITS,
) -> Path:
    """Validate ``copy_dir`` and ``receipt_path`` offline, then atomically publish the exact bytes."""
    archive_bytes = check_copy(pins_path, copy_dir, now_dt, limits)
    check_run_receipt(receipt_path, copy_dir)
    _require(not out_dir.is_symlink(), "output directory must not be a symbolic link")
    out_dir.mkdir(parents=True, exist_ok=True)
    target = out_dir / mirror.ARCHIVE_NAME
    with tempfile.TemporaryDirectory(prefix=STAGE_PREFIX, dir=out_dir) as work:
        staged = Path(work) / mirror.ARCHIVE_NAME
        staged.write_bytes(archive_bytes)
        _publish_staged([(staged, target)])
    return target


def _add_common_options(parser: argparse.ArgumentParser) -> None:
    parser.add_argument("--pins", required=True, type=Path, action=_OnceAction)
    parser.add_argument("--copy-dir", required=True, type=Path, action=_OnceAction)
    parser.add_argument("--now", action=_OnceAction, help="ISO-8601 UTC timestamp")


def build_parser() -> argparse.ArgumentParser:
    """Construct the CLI argument parser for ``make``, ``check`` and ``install``."""
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    sub = parser.add_subparsers(dest="command", required=True)

    make_parser = sub.add_parser("make")
    _add_common_options(make_parser)
    make_parser.add_argument(
        "--source-base-url",
        action=_OnceAction,
        help="loopback-only http(s) origin override for offline fixture servers",
    )

    check_parser = sub.add_parser("check")
    _add_common_options(check_parser)

    install_parser = sub.add_parser("install")
    _add_common_options(install_parser)
    install_parser.add_argument("--run-receipt", required=True, type=Path, action=_OnceAction)
    install_parser.add_argument("--out", required=True, type=Path, action=_OnceAction)
    return parser


def main(argv: list[str] | None = None) -> int:
    """CLI entry point returning 0 on success, 1 on ``own copy`` refusal and 2 on usage error."""
    args = build_parser().parse_args(argv)
    try:
        now_dt = datetime.now(UTC) if args.now is None else _parse_utc(args.now, "--now")
        if args.command == "make":
            make_copy(args.pins, args.copy_dir, now_dt, args.source_base_url)
            return 0
        if args.command == "check":
            check_copy(args.pins, args.copy_dir, now_dt)
            return 0
        install_copy(args.pins, args.copy_dir, args.run_receipt, args.out, now_dt)
        return 0
    except CopyError as error:
        cause = str(error)
    except (OSError, OverflowError) as error:
        cause = type(error).__name__
    sys.stderr.write(f"own copy missing, old or damaged: plugins-copy ({cause})\n")
    return 1


if __name__ == "__main__":
    sys.exit(main())
