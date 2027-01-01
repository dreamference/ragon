"""Ragon Image Search Service.

Implements ``specs/DREAMFERENCE_IMAGE_SEARCH.md``: a standalone sidecar (the
``dreamference-image-search`` container) that lets the assistant search the web for images and
embed them inline. One ``POST /search`` call runs the whole funnel -- SearXNG's image category
with a wide candidate pool, in-memory thumbnail fetches behind a hardened SSRF guard, a SigLIP
pre-filter over the thumbnails, perceptual-hash collapse of visual near-duplicates, a vision
re-rank by the served multimodal model with the full downloads already prefetching
speculatively, and finally persistence of the winners into a local store that ``ragon web`` and
the desktop app serve back at ``/images/{file_id}.jpg`` (specs/DREAMFERENCE_RAGON_ASK.md §6).
Caching locally is the point: hotlinked images die of CORP blocks and link rot; cached ones render forever.

**Deviation from the spec, stated loudly:** the spec names FastAPI. This service is standard
library plus Pillow instead, for the same reason the Gmail sidecar is stdlib-only -- it runs in
a stock ``python:3-slim`` container from a single staged file, with nothing to install at boot
beyond Pillow itself, and an install-at-boot dependency stack is exactly what an air-gapped
target cannot afford. The spec's architecture (endpoints, funnel, hourly GC) is implemented
whole; only the web framework differs. Pillow is import-guarded: without it the funnel still
runs, minus decoding-dependent stages (pHash collapse, JPEG re-encode).

Like the Gmail service, this module runs in two worlds: imported by Dreamference on the host
(for registration metadata and tests) and executed as ``__main__`` inside the container. It must
therefore stay a single self-contained file.
"""

import base64
import contextlib
import errno
import hashlib
import hmac
import io
import ipaddress
import json
import math
import os
import pathlib
import re
import socket
import sqlite3
import ssl
import stat
import threading
import time
import urllib.parse
import urllib.request
from collections.abc import Callable
from concurrent.futures import Future, ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any, Final, Protocol, cast

try:  # Pillow is the one third-party need; every use degrades without it.
    from PIL import Image
except ImportError:  # pragma: no cover - exercised only in a bare container
    Image = None  # type: ignore[assignment]

# The largest unread request body read and dropped before an error answer (Windows resets otherwise).
DRAIN_LIMIT_BYTES: Final[int] = 64 * 1024
SERVICE_PORT: Final[int] = 8768

# The funnel's shape, straight from the spec: a wide pool in, eight ranked, a few embedded.
CANDIDATE_POOL_SIZE: Final[int] = 30
RANK_CANDIDATES: Final[int] = 8
MAX_VISION_REPLY_BYTES: Final[int] = 64 * 1024
RESULT_COUNT: Final[int] = 4
MAX_RESULT_COUNT: Final[int] = 10
HTTP_OK: Final[int] = 200
HTTP_REDIRECT_STATUSES: Final[tuple[int, ...]] = (301, 302, 303, 307, 308)
HTTP_PORT: Final[int] = 80
HTTPS_PORT: Final[int] = 443
HTTP_SCHEME: Final[str] = "http"
LOCALHOST: Final[str] = "localhost"
HTTPS_SCHEME: Final[str] = "https"
FILE_ID_KEY: Final[str] = "file_id"
THUMB_EDGE_PIXELS: Final[int] = 256
HEALTH_PATH: Final[str] = "/health"
SEARCH_PATH: Final[str] = "/search"
ALLOWED_SCHEMES: Final[tuple[str, ...]] = (HTTP_SCHEME, HTTPS_SCHEME)
PHASH_HAMMING_MAX: Final[int] = 8

# Thumbnails are fetched in memory and deliberately small; full images are bounded too, because
# the downloader talks to the open internet and a cap is the difference between a slow site and
# a memory exhaustion.
THUMB_MAX_BYTES: Final[int] = 512 * 1024
THUMB_TIMEOUT_SECONDS: Final[float] = 5.0
FULL_MAX_BYTES: Final[int] = 15 * 1024 * 1024
FULL_TIMEOUT_SECONDS: Final[float] = 20.0
REDIRECT_CAP: Final[int] = 3
# The largest search request body read: five short queries and a count fit many times over.
MAX_REQUEST_BYTES: Final[int] = 1024 * 1024

GC_MAX_AGE_SECONDS: Final[int] = 7 * 24 * 3600
GC_INTERVAL_SECONDS: Final[int] = 3600
GC_MAX_VOLUME_BYTES: Final[int] = 2 * 1024 * 1024 * 1024

# The one SSRF exemption the funnel needs: SearXNG returns `thumbnail_src` as its own relative
# `/image_proxy?url=...` route, which resolves to a private container address. Thumbnails may
# therefore fetch from the SearXNG host alone; full-size downloads get no exemptions at all.
AUTH_HEADER: Final[str] = "X-Ragon-Image-Token"

SEARXNG_URL_ENV: Final[str] = "RAGON_SEARXNG_URL"
SIGLIP_URL_ENV: Final[str] = "RAGON_SIGLIP_URL"
VISION_URL_ENV: Final[str] = "RAGON_VISION_URL"
VISION_MODEL_ENV: Final[str] = "RAGON_VISION_MODEL"
# The bearer and the CA file for a model gate that has accounts (AUTH §6, §13).
VISION_KEY_ENV: Final[str] = "RAGON_VISION_KEY"
VISION_CA_ENV: Final[str] = "RAGON_VISION_CA"
DATA_DIR_ENV: Final[str] = "RAGON_DATA_DIR"
SECRET_ENV: Final[str] = "RAGON_IMAGE_SECRET"
SECRET_FILE_ENV: Final[str] = "RAGON_IMAGE_SECRET_FILE"
BIND_HOST_ENV: Final[str] = "RAGON_IMAGE_BIND_HOST"
CONTAINER_BIND_HOST: Final[str] = "0.0.0.0"

# Magic bytes accepted from the network. Sniffing the payload rather than trusting Content-Type
# is what keeps an attacker-controlled URL from handing the pipeline an HTML page or worse.
_MAGIC: Final[tuple[tuple[bytes, str], ...]] = (
    (b"\xff\xd8\xff", "image/jpeg"),
    (b"\x89PNG\r\n\x1a\n", "image/png"),
    (b"GIF87a", "image/gif"),
    (b"GIF89a", "image/gif"),
)


_RIFF: Final[bytes] = b"RIFF"
_WEBP: Final[bytes] = b"WEBP"


class FetchRejectedError(Exception):
    """A download refused by the hardened fetcher, with the reason in the message."""


FetchRejected = FetchRejectedError


class _Picture(Protocol):
    """The slice of a PIL image the perceptual hash reads."""

    def convert(self, mode: str, /) -> "_Picture":
        """Converts to a pixel mode."""
        ...

    def resize(self, size: tuple[int, int], /) -> "_Picture":
        """Scales to a size."""
        ...

    def tobytes(self) -> bytes:
        """Returns the raw pixel bytes (one per pixel in mode L)."""
        ...


class _Readable(Protocol):
    """The one method of a response body the capped reader needs."""

    def read(self, size: int, /) -> bytes:
        """Reads up to ``size`` bytes."""
        ...


def sniff_image_type(payload: bytes) -> str | None:
    """Identifies an image payload by its magic bytes.

    Args:
        payload (bytes): The first bytes of a downloaded body.

    Returns:
        Optional[str]: The MIME type, or None if the bytes are not a known image format.
    """
    for magic, mime in _MAGIC:
        if payload.startswith(magic):
            return mime
    if payload[:4] == _RIFF and payload[8:12] == _WEBP:
        return "image/webp"
    return None


class HardenedFetcher:
    """Downloads a URL from the open internet without letting it probe the Docker network.

    The defenses are the spec's list: DNS resolution up front with every address checked
    against the private ranges (pinning -- the checked address is the one connected to, so a
    rebinding DNS answer cannot swap targets between check and connect), a redirect cap with
    every hop re-validated, a streamed size cap, and magic-byte sniffing of the result.
    """

    @classmethod
    def assert_public(
        cls,
        host: str,
        allow_hosts: frozenset = frozenset(),
        resolver: Callable[..., list] = socket.getaddrinfo,
    ) -> str:
        """Resolves a hostname and rejects it unless every address is publicly routable.

        Args:
            host (str): Hostname or address literal from the URL.
            allow_hosts (frozenset): Hostnames exempt from the private-address check.
            resolver (Callable): DNS resolution function, injectable for tests.

        Returns:
            str: The first of the host's pinned IP addresses.
        """
        return cls.public_addresses(host, allow_hosts=allow_hosts, resolver=resolver)[0]

    @classmethod
    def public_addresses(
        cls,
        host: str,
        allow_hosts: frozenset = frozenset(),
        resolver: Callable[..., list] = socket.getaddrinfo,
    ) -> list[str]:
        """The check of `assert_public`, returning every address that passed it.

        Args:
            host (str): Hostname or address literal from the URL.
            allow_hosts (frozenset): Hostnames exempt from the private-address check.
            resolver (Callable): DNS resolution function, injectable for tests.

        Returns:
            list[str]: The pinned addresses, never empty, each once and in the resolver's order.
        """
        try:
            infos = resolver(host, None)
        except OSError as exc:
            raise FetchRejectedError(f"DNS failure for {host}: {exc}") from exc
        if not infos:
            raise FetchRejectedError(f"{host} resolved to nothing")
        # `getaddrinfo` names an address once per socket type.
        addresses = list(dict.fromkeys(info[4][0] for info in infos))
        if host in allow_hosts:
            return addresses
        for address in addresses:
            try:
                parsed = ipaddress.ip_address(address)
            except ValueError as exc:
                raise FetchRejectedError(f"{host} resolved to non-address {address!r}") from exc
            # `not is_global` catches what the named ranges miss: RFC 6598's 100.64/10, which
            # Tailscale numbers tailnets from, is neither private nor global.
            if (
                parsed.is_private
                or parsed.is_loopback
                or parsed.is_link_local
                or parsed.is_multicast
                or parsed.is_reserved
                or parsed.is_unspecified
                or not parsed.is_global
            ):
                raise FetchRejectedError(f"{host} resolves to non-public address {address}")
        return addresses

    @classmethod
    def fetch(
        cls,
        url: str,
        max_bytes: int,
        timeout: float,
        allow_hosts: frozenset = frozenset(),
        resolver: Callable[..., list] = socket.getaddrinfo,
        opener: Callable[[str, str, float], Any] | None = None,
    ) -> bytes:
        """Downloads a URL under the full set of guards.

        Args:
            url (str): The http(s) URL to fetch.
            max_bytes (int): Hard cap on the body size.
            timeout (float): Per-request timeout in seconds.
            allow_hosts (frozenset): Hostnames exempt from the private-address check.
            resolver (Callable): DNS resolution function, injectable for tests.
            opener (Optional[Callable]): Callable ``(url, pinned_ip, timeout) -> response`` for tests; the
                default opens a real pinned-IP connection.

        Returns:
            bytes: The body, verified to start with a known image format's magic bytes.
        """
        current = url
        for _ in range(REDIRECT_CAP + 1):
            parsed = urllib.parse.urlparse(current)
            if parsed.scheme not in ALLOWED_SCHEMES:
                raise FetchRejectedError(f"scheme {parsed.scheme!r} refused")
            host = parsed.hostname
            if not host:
                raise FetchRejectedError("URL carries no host")
            pinned, *others = cls.public_addresses(host, allow_hosts=allow_hosts, resolver=resolver)
            response = (
                opener(current, pinned, timeout)
                if opener
                else cls._open(current, pinned, timeout, others)
            )
            status = getattr(response, "status", HTTP_OK)
            if status in HTTP_REDIRECT_STATUSES:
                location = response.headers.get("Location")
                response.close()
                if not location:
                    raise FetchRejectedError("redirect without Location")
                current = urllib.parse.urljoin(current, location)
                continue
            if status != HTTP_OK:
                response.close()
                raise FetchRejectedError(f"HTTP {status}")
            body = cls._read_capped(response, max_bytes)
            response.close()
            if sniff_image_type(body) is None:
                raise FetchRejectedError("payload is not a known image format")
            return body
        raise FetchRejectedError("redirect cap exceeded")

    @classmethod
    def _connect(cls, addresses: list[str], port: int, timeout: float) -> socket.socket:
        """Connects to the first of several pinned addresses that answers, within one time limit.

        Args:
            addresses (list[str]): Addresses `public_addresses` validated.
            port (int): Port to connect to.
            timeout (float): Limit for connecting, shared by the addresses; then the read timeout.

        Returns:
            socket.socket: The connected socket.
        """
        if len(addresses) == 1:
            return socket.create_connection((addresses[0], port), timeout=timeout)
        deadline = time.monotonic() + timeout
        failure: OSError = TimeoutError("timed out")
        for index, address in enumerate(addresses):
            left = deadline - time.monotonic()
            if left <= 0:
                break
            # Each but the last gets half of what is left, so a silent one cannot use it all.
            share = left if index == len(addresses) - 1 else left / 2
            try:
                sock = socket.create_connection((address, port), timeout=share)
            except OSError as exc:
                failure = exc
                continue
            sock.settimeout(timeout)
            return sock
        raise failure

    @classmethod
    def _open(cls, url: str, pinned_ip: str, timeout: float, others: list[str] | None = None):
        """Opens a connection to the pinned address while presenting the original hostname.

        Args:
            url (str): The URL being fetched.
            pinned_ip (str): The address `assert_public` validated.
            timeout (float): Connect/read timeout in seconds.
            others (Optional[list[str]]): Further validated addresses, tried if this one fails.

        Returns:
            http.client.HTTPResponse: The live response object.
        """
        import http.client

        parsed = urllib.parse.urlparse(url)
        host = parsed.hostname or ""
        port = parsed.port or (HTTPS_PORT if parsed.scheme == HTTPS_SCHEME else HTTP_PORT)
        path = parsed.path or "/"
        if parsed.query:
            path += "?" + parsed.query
        conn: http.client.HTTPConnection
        if parsed.scheme == HTTPS_SCHEME:
            raw = cls._connect([pinned_ip, *(others or [])], port, timeout)
            context = ssl.create_default_context()
            sock = context.wrap_socket(raw, server_hostname=host)
            conn = http.client.HTTPSConnection(host, port, timeout=timeout)
            conn.sock = sock
        else:
            conn = http.client.HTTPConnection(pinned_ip, port, timeout=timeout)
            if others:
                conn.sock = cls._connect([pinned_ip, *others], port, timeout)
        conn.request(
            "GET",
            path,
            headers={"Host": host, "User-Agent": "ragon-image-search/1.0", "Accept": "image/*"},
        )
        return conn.getresponse()

    @classmethod
    def _read_capped(cls, response: _Readable, max_bytes: int) -> bytes:
        """Streams a response body up to a hard size cap.

        Args:
            response (_Readable): An object with a file-like ``read``.
            max_bytes (int): The cap; a body that exceeds it is refused, not truncated.

        Returns:
            bytes: The complete body.
        """
        chunks = []
        remaining = max_bytes + 1
        while remaining > 0:
            chunk = response.read(min(65536, remaining))
            if not chunk:
                break
            chunks.append(chunk)
            remaining -= len(chunk)
        body = b"".join(chunks)
        if len(body) > max_bytes:
            raise FetchRejectedError(f"body exceeds {max_bytes} bytes")
        if not body:
            raise FetchRejectedError("empty body")
        return body


def phash64(image: _Picture) -> int:
    """Computes a 64-bit perceptual hash of an image.

    The classic pHash recipe: 32x32 grayscale, 2D DCT-II, the top-left 8x8 of coefficients
    minus the DC term, thresholded at their median. Implemented directly so the container
    needs no numpy or imagehash -- 32x32 is small enough that plain loops are instant.

    Args:
        image (_Picture): A PIL image.

    Returns:
        int: The 64-bit hash.
    """
    size = 32
    gray = image.convert("L").resize((size, size))
    pixels = list(gray.tobytes())
    rows = [pixels[i * size : (i + 1) * size] for i in range(size)]

    cos = [
        [math.cos((2 * x + 1) * u * math.pi / (2 * size)) for x in range(size)] for u in range(8)
    ]
    row_dct = [
        [sum(rows[y][x] * cos[u][x] for x in range(size)) for u in range(8)] for y in range(size)
    ]
    coeffs = [
        [sum(row_dct[y][u] * cos[v][y] for y in range(size)) for u in range(8)] for v in range(8)
    ]

    flat = [coeffs[v][u] for v in range(8) for u in range(8)][1:]
    ordered = sorted(flat)
    median = ordered[len(ordered) // 2]
    bits = 0
    for value in flat:
        bits = (bits << 1) | (1 if value > median else 0)
    return bits


def hamming(a: int, b: int) -> int:
    """Counts differing bits between two 64-bit hashes.

    Args:
        a (int): First hash.
        b (int): Second hash.

    Returns:
        int: The Hamming distance.
    """
    return bin(a ^ b).count("1")


class UndecodableImageError(ValueError):
    """The full payload cannot be decoded as an image."""


class ImageStore:
    """The sidecar's persistence: image files on disk, dedupe metadata in SQLite.

    The database lives beside the images so the whole store is one directory, which is what
    lets the runner mount a single user-owned path instead of a root-owned named volume --
    the same permission trap the torch.compile cache hit, avoided the same way.
    """

    def __init__(self, data_dir: str):
        """Opens (creating if needed) the store under a directory.

        Args:
            data_dir (str): Directory for ``images/`` and ``db.sqlite``.
        """
        self.data_dir = data_dir
        self.images_dir = str(pathlib.Path(data_dir) / "images")
        pathlib.Path(self.images_dir).mkdir(exist_ok=True, parents=True)
        self._lock = threading.Lock()
        self._db = sqlite3.connect(
            str(pathlib.Path(data_dir) / "db.sqlite"), check_same_thread=False
        )
        self._db.execute(
            "CREATE TABLE IF NOT EXISTS images ("
            "file_id TEXT PRIMARY KEY, source_url TEXT UNIQUE, phash INTEGER,"
            "title TEXT, created REAL)"
        )
        self._db.commit()

    def path(self, file_id: str) -> str:
        """Maps a file id to its on-disk path.

        Args:
            file_id (str): The stored image's identifier.

        Returns:
            str: Absolute path of the JPEG.
        """
        return str(pathlib.Path(self.images_dir) / f"{file_id}.jpg")

    def lookup_source(self, source_url: str) -> dict[str, Any] | None:
        """Finds a previously cached image by its source URL.

        Args:
            source_url (str): The original image URL.

        Returns:
            Optional[Dict[str, Any]]: The row, or None. A row whose file is gone or empty is
                treated as absent and purged.
        """
        with self._lock:
            row = self._db.execute(
                "SELECT file_id, phash, title FROM images WHERE source_url=?", (source_url,)
            ).fetchone()
        if not row:
            return None
        try:
            stored = pathlib.Path(self.path(row[0])).stat().st_size
        except OSError:
            stored = 0
        if not stored:
            with self._lock:
                self._db.execute("DELETE FROM images WHERE file_id=?", (row[0],))
                self._db.commit()
            return None
        return {"file_id": row[0], "phash": row[1], "title": row[2]}

    def lookup_id(self, file_id: str) -> dict[str, Any] | None:
        """Finds a cached image's metadata by its file id.

        Args:
            file_id (str): The stored image's identifier.

        Returns:
            Optional[Dict[str, Any]]: ``source_url`` and ``title``, or None.
        """
        with self._lock:
            row = self._db.execute(
                "SELECT source_url, title FROM images WHERE file_id=?", (file_id,)
            ).fetchone()
        return {"source_url": row[0], "title": row[1]} if row else None

    def persist(
        self,
        source_url: str,
        payload: bytes,
        title: str,
        phash: int | None,
        *,
        require_decodable: bool = False,
    ) -> str:
        """Writes an image to disk and records its metadata.

        Args:
            source_url (str): Where the bytes came from.
            payload (bytes): The image body. Re-encoded to JPEG when Pillow is present, which
                also normalises the format and strips any non-image payload.
            title (str): Human title for the markdown alt text.
            phash (Optional[int]): Perceptual hash, if one was computed.
            require_decodable (bool): Refuse invalid image bytes when Pillow is available.

        Returns:
            str: The new file id.
        """
        file_id = hashlib.sha256(source_url.encode()).hexdigest()[:16]
        if Image is not None:
            try:
                decoded = Image.open(io.BytesIO(payload)).convert("RGB")
                out = io.BytesIO()
                decoded.save(out, format="JPEG", quality=90)
                payload = out.getvalue()
            except Exception as exc:
                if require_decodable:
                    raise UndecodableImageError("full image cannot be decoded") from exc
        # The new file replaces the old in one step, so a reader is never served half an image.
        target = pathlib.Path(self.path(file_id))
        temporary = target.with_name(f"{target.name}.{os.getpid()}.{threading.get_ident()}.tmp")
        try:
            with open(temporary, "wb") as fh:  # noqa: PTH123 - the half-written-file test wraps open
                fh.write(payload)
                # A power loss must not leave a row for an empty file.
                fh.flush()
                os.fsync(fh.fileno())
            # GC must not see the new JPEG as an orphan before its row is recorded.
            with self._lock, self._db:
                temporary.replace(target)
                self._flush_image_directory()
                self._db.execute(
                    "INSERT OR REPLACE INTO images (file_id, source_url, phash, title, created)"
                    " VALUES (?,?,?,?,?)",
                    (file_id, source_url, phash, title, time.time()),
                )
        finally:
            temporary.unlink(missing_ok=True)
        return file_id

    def _flush_image_directory(self) -> None:
        """Flushes the renamed entry where directory syncing is supported."""
        with contextlib.suppress(OSError):
            folder = os.open(self.images_dir, os.O_RDONLY)
            try:
                os.fsync(folder)
            finally:
                os.close(folder)

    def collect_garbage(
        self,
        now: float | None = None,
        max_age: int = GC_MAX_AGE_SECONDS,
        max_bytes: int = GC_MAX_VOLUME_BYTES,
    ) -> int:
        """Deletes expired images, then trims oldest-first to the volume cap.

        Args:
            now (Optional[float]): The clock, injectable for tests.
            max_age (int): Age past which an image is deleted.
            max_bytes (int): Total size cap for the store.

        Returns:
            int: Number of images removed.
        """
        now = time.time() if now is None else now
        with self._lock:
            rows = dict(self._db.execute("SELECT file_id, COALESCE(created, 0) FROM images"))
            files = []
            for file_id, created in rows.items():
                try:
                    size = pathlib.Path(self.path(file_id)).lstat().st_size
                except OSError:
                    size = 0
                files.append((created, file_id, size))

            for path in pathlib.Path(self.images_dir).glob("*.jpg"):
                if path.stem in rows or not re.fullmatch(r"[0-9a-f]{16}", path.stem):
                    continue
                try:
                    metadata = path.lstat()
                except OSError:
                    continue
                if stat.S_ISREG(metadata.st_mode):
                    files.append((metadata.st_mtime, path.stem, metadata.st_size))

            total = sum(size for _, _, size in files)
            removed = 0
            for created, file_id, size in sorted(files):
                if (now - created > max_age or total > max_bytes) and self._delete(file_id):
                    total -= size
                    removed += 1
            return removed

    def _delete(self, file_id: str) -> bool:
        """Removes one image and its row while the caller holds the store lock."""
        try:
            pathlib.Path(self.path(file_id)).unlink(missing_ok=True)
        except OSError:
            return False
        with self._db:
            self._db.execute("DELETE FROM images WHERE file_id=?", (file_id,))
        return True


class SearxngClient:
    """Queries SearXNG on the sidecar network for image results."""

    def __init__(self, base_url: str):
        """Stores the configuration.

        Args:
            base_url (str): SearXNG base URL, e.g. ``http://dreamference-searxng:8080``.
        """
        self.base_url = base_url.rstrip("/")
        self.host = urllib.parse.urlparse(self.base_url).hostname or ""

    def search_images(self, query: str) -> list[dict[str, str]]:
        """Runs one image-category search.

        Args:
            query (str): The search text.

        Returns:
            List[Dict[str, str]]: Candidates with ``image_url``, ``thumb_url``, ``title``.
                ``thumb_url`` is resolved against the SearXNG base because results routinely
                carry it as SearXNG's own relative ``/image_proxy`` route.
        """
        params = urllib.parse.urlencode({"q": query, "categories": "images", "format": "json"})
        request = urllib.request.Request(f"{self.base_url}/search?{params}")
        with urllib.request.urlopen(request, timeout=15) as response:
            data = json.loads(response.read().decode())
        candidates = []
        for item in data.get("results", []):
            image_url = item.get("img_src") or ""
            if not image_url.startswith("http"):
                continue
            thumb = item.get("thumbnail_src") or image_url
            candidates.append(
                {
                    "image_url": image_url,
                    "thumb_url": urllib.parse.urljoin(self.base_url + "/", thumb),
                    "title": (item.get("title") or "image").strip(),
                }
            )
        return candidates


class SiglipClient:
    """Scores thumbnails against the query through the Infinity embeddings sidecar."""

    def __init__(self, base_url: str, model: str = ""):
        """Stores the configuration.

        Args:
            base_url (str): The Infinity server, e.g. ``http://dreamference-siglip:9100``.
            model (str): Model id to name in requests; Infinity defaults to its only model.
        """
        self.base_url = base_url.rstrip("/")
        self.model = model

    def _embed(self, inputs: list[str], modality: str) -> list[list[float]]:
        """Posts one embeddings request.

        Args:
            inputs (List[str]): Texts, or data-URI images.
            modality (str): ``"text"`` or ``"image"``.

        Returns:
            List[List[float]]: One vector per input, in order.
        """
        payload: dict[str, Any] = {"input": inputs, "modality": modality}
        if self.model:
            payload["model"] = self.model
        request = urllib.request.Request(
            f"{self.base_url}/embeddings",
            data=json.dumps(payload).encode(),
            headers={"Content-Type": "application/json"},
        )
        with urllib.request.urlopen(request, timeout=60) as response:
            data = json.loads(response.read().decode())
        rows = sorted(data.get("data", []), key=lambda r: r.get("index", 0))
        return [row["embedding"] for row in rows]

    def score(self, query: str, thumbnails: list[bytes]) -> list[float]:
        """Cosine-scores thumbnails against a query.

        Args:
            query (str): The search text.
            thumbnails (List[bytes]): Image payloads.

        Returns:
            List[float]: One score per thumbnail, in order.
        """
        text_vec = self._embed([query], "text")[0]
        uris = ["data:image/jpeg;base64," + base64.b64encode(t).decode() for t in thumbnails]
        image_vecs = self._embed(uris, "image")

        def cosine(a: list[float], b: list[float]) -> float:
            dot = sum(x * y for x, y in zip(a, b, strict=False))
            norm = math.sqrt(sum(x * x for x in a)) * math.sqrt(sum(y * y for y in b))
            return dot / norm if norm else 0.0

        return [cosine(text_vec, vec) for vec in image_vecs]


class VisionRanker:
    """Re-ranks the shortlist with the served multimodal model."""

    def __init__(self, base_url: str, model: str, api_key: str = "", ca_file: str = ""):
        """Stores the configuration.

        Args:
            base_url (str): OpenAI-compatible base URL including ``/v1``.
            model (str): Served model id.
            api_key (str): The node's service key, sent as a bearer; the Model Gate refuses a
                model request without one once the node has accounts.
            ca_file (str): The node's CA, trusted for an ``https`` gate.
        """
        self.base_url = base_url.rstrip("/")
        self.model = model
        self.api_key = api_key
        self.ca_file = ca_file

    def _may_send_key(self) -> bool:
        """Allow the model key over TLS or direct HTTP to loopback."""
        url = urllib.parse.urlsplit(self.base_url)
        if url.scheme == HTTPS_SCHEME:
            return True
        if url.scheme != HTTP_SCHEME or not url.hostname:
            return False
        if url.hostname == LOCALHOST:
            return True
        try:
            return ipaddress.ip_address(url.hostname).is_loopback
        except ValueError:
            return False

    def _complete(self, request: urllib.request.Request) -> str:
        context = ssl.create_default_context(cafile=self.ca_file or None)
        if self.api_key and self._may_send_key():
            request.add_unredirected_header("Authorization", f"Bearer {self.api_key}")
            opener = urllib.request.build_opener(
                urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=context)
            )
            response = opener.open(request, timeout=120)
        else:
            response = urllib.request.urlopen(request, timeout=120, context=context)
        with response:
            raw = response.read(MAX_VISION_REPLY_BYTES + 1)
        if len(raw) > MAX_VISION_REPLY_BYTES:
            raise ValueError("the ranking reply is over its size limit")
        data = json.loads(raw.decode())
        return cast(str, data["choices"][0]["message"]["content"])

    def rank(self, query: str, thumbnails: list[bytes]) -> list[int]:
        """Asks the model to order thumbnails by relevance.

        Args:
            query (str): The search text.
            thumbnails (List[bytes]): The shortlisted thumbnail payloads.

        Returns:
            List[int]: Indices into ``thumbnails``, best first. Falls back to the given order
                if the model's answer is not the strict JSON asked for -- ranking is an
                improvement, never a gate.
        """
        content: list[dict[str, Any]] = [
            {
                "type": "text",
                "text": (
                    f"You are filtering image search results for the query {query!r}. "
                    f"Of these {len(thumbnails)} images, which actually show what the query asks "
                    "for? Answer with ONLY a JSON array of the matching image numbers, best "
                    "first, e.g. [2,0]. Numbers are 0-based. EXCLUDE any image that does not "
                    "clearly match -- an empty array [] is a valid answer. Never pad the array "
                    "with unrelated images."
                ),
            }
        ]
        for thumb in thumbnails:
            content.append(
                {
                    "type": "image_url",
                    "image_url": {
                        "url": "data:image/jpeg;base64," + base64.b64encode(thumb).decode()
                    },
                }
            )
        request = urllib.request.Request(
            f"{self.base_url}/chat/completions",
            data=json.dumps(
                {
                    "model": self.model,
                    "messages": [{"role": "user", "content": content}],
                    "max_tokens": 200,
                    "temperature": 0,
                }
            ).encode(),
            headers={"Content-Type": "application/json"},
        )
        fallback = list(range(len(thumbnails)))
        try:
            text = self._complete(request)
            match = re.search(r"\[[\d,\s]*\]", text)
            order = json.loads(match.group(0)) if match else []
        except Exception:  # noqa: BLE001 - any ranker fault falls back to the funnel order
            return fallback
        if match is None:
            return fallback
        # A successful verdict is a *filter*: indices the model left out are rejected, not
        # backfilled -- padding with unrelated images is exactly the failure this exists to
        # stop. Only a transport or parse failure falls back to the unfiltered order.
        seen = [i for i in order if isinstance(i, int) and 0 <= i < len(thumbnails)]
        return list(dict.fromkeys(seen))


class SearchUpstreamError(RuntimeError):
    """No requested image query reached a successful upstream response."""


class ImageSearchService:
    """The funnel, wired from collaborators so every stage is testable offline.

    Each stage degrades rather than gates: no SigLIP means the first eight candidates go to
    ranking, no vision model means SigLIP's order stands, and a candidate whose thumbnail or
    full image cannot be fetched simply drops out.
    """

    def __init__(
        self,
        store: ImageStore,
        searxng: SearxngClient,
        siglip: SiglipClient | None,
        ranker: VisionRanker | None,
        fetcher: type[HardenedFetcher] = HardenedFetcher,
    ):
        """Stores the configuration.

        Args:
            store (ImageStore): Persistence for winners.
            searxng (SearxngClient): Candidate source.
            siglip (Optional[SiglipClient]): Pre-filter; skipped when None or failing.
            ranker (Optional[VisionRanker]): Vision re-rank; skipped when None or failing.
            fetcher (type): The hardened downloader; injectable for tests.
        """
        self.store = store
        self.searxng = searxng
        self.siglip = siglip
        self.ranker = ranker
        self.fetcher = fetcher
        self._pool = ThreadPoolExecutor(max_workers=8)

    @staticmethod
    def alt_text(title: str) -> str:
        """Makes a page's image title safe to stand between an embed's brackets.

        The title is the web page's, and the model is told to copy the embed lines verbatim: a
        bracket, parenthesis or line break in it would end the embed early and let the page write
        its own markdown (a link, or an image from its own server) into the reply.

        Args:
            title (str): The title SearXNG or the store gave.

        Returns:
            str: The title on one line, without markdown's bracket characters, at most 120 long.
        """
        cleaned = re.sub(r"[\\\[\]()<>\x00-\x1f\x7f]+", " ", title)
        return " ".join(cleaned.split())[:120].strip() or "image"

    def search(self, queries: list[str], count: int = RESULT_COUNT) -> dict[str, str]:
        """Runs the full funnel for a set of queries.

        Args:
            queries (List[str]): One or more search texts; results are merged round-robin.
            count (int): How many images the user asked for; clamped to
                ``1..MAX_RESULT_COUNT`` and satisfied unless fewer relevant images exist.

        Returns:
            Dict[str, str]: The tool response (`image_search_mcp.py`): markdown embeds plus instructions.
        """
        count = max(1, min(int(count or RESULT_COUNT), MAX_RESULT_COUNT))
        candidates = self._gather(queries)
        query_text = "; ".join(queries)

        # Dedupe lookup first: a known source URL reuses its cached file and skips every
        # network stage for that candidate -- but it does NOT skip judgment. An image cached
        # for one query is not thereby relevant to the next, so cached candidates ride
        # through the ranking like the rest, with their local file standing in for the
        # thumbnail. Seen live: a person search re-served three unrelated cached images
        # because the cache was treated as pre-approved.
        entries = []
        for cand in candidates:
            row = self.store.lookup_source(cand["image_url"])
            if row:
                cand = dict(cand, file_id=row["file_id"], title=row["title"] or cand["title"])
            entries.append(cand)

        winners = self._run_funnel(query_text, entries, count)

        if not winners:
            return {
                "response": "No embeddable images were found for this search.",
                "instructions": "Tell the user the image search came up empty.",
            }
        lines = [f"![{self.alt_text(w['title'])}](/images/{w['file_id']}.jpg)" for w in winners]
        markdown = "\n\n".join(lines)
        # The instructions restate the embeds because models given only a pointer ("embed the
        # above") have answered `Done` and shown nothing -- the images render only if the model
        # copies these lines into its reply, so the tool says so twice and shows them twice.
        return {
            "response": markdown,
            "instructions": (
                "Write your answer to the user now, and include the following Markdown "
                "image lines in it VERBATIM -- copying them into the reply is what makes "
                "the images visible to the user. Do not merely acknowledge them, do not "
                "describe them instead, and never answer with just 'Done'.\n\n" + markdown
            ),
        }

    def _gather(self, queries: list[str]) -> list[dict[str, str]]:
        """Merges per-query result lists round-robin and dedupes by image URL.

        Args:
            queries (List[str]): The search texts.

        Returns:
            List[Dict[str, str]]: At most ``CANDIDATE_POOL_SIZE`` candidates.
        """
        per_query = []
        first_error = None
        for query in queries:
            try:
                per_query.append(self.searxng.search_images(query))
            except Exception as exc:  # noqa: BLE001 - one failed query must not sink the others
                if first_error is None:
                    first_error = exc
        if not per_query and first_error is not None:
            raise SearchUpstreamError(str(first_error)) from first_error
        return self._round_robin(per_query)

    @staticmethod
    def _round_robin(per_query: list[list[dict[str, str]]]) -> list[dict[str, str]]:
        """Interleaves result lists by rank and drops repeated image URLs.

        Args:
            per_query (List[List[Dict[str, str]]]): One result list per query.

        Returns:
            List[Dict[str, str]]: At most ``CANDIDATE_POOL_SIZE`` candidates.
        """
        interleaved = (
            results[rank]
            for rank in range(max((len(r) for r in per_query), default=0))
            for results in per_query
            if rank < len(results)
        )
        merged: list[dict[str, str]] = []
        seen: set[str] = set()
        for candidate in interleaved:
            if candidate["image_url"] not in seen:
                seen.add(candidate["image_url"])
                merged.append(candidate)
            if len(merged) >= CANDIDATE_POOL_SIZE:
                break
        return merged

    def _run_funnel(
        self, query: str, candidates: list[dict[str, str]], need: int
    ) -> list[dict[str, str]]:
        """Thumbnails, SigLIP, pHash collapse, speculative prefetch, vision rank, persist.

        Args:
            query (str): Combined query text for scoring and ranking.
            candidates (List[Dict[str, str]]): Fresh candidates, funnel order.
            need (int): How many winners to return.

        Returns:
            List[Dict[str, str]]: Winners with ``file_id`` and ``title``.
        """
        thumbs = self._fetch_thumbnails(candidates)
        if not thumbs:
            return []
        rank_pool = max(RANK_CANDIDATES, min(need + 2, CANDIDATE_POOL_SIZE))
        kept = self._prefilter(query, thumbs, rank_pool)
        kept = self._collapse(kept)
        kept = kept[:rank_pool]

        # Speculative prefetch: every fresh rank candidate's full download starts before the
        # vision verdict, so the verdict reconciles against bytes already in flight. Cached
        # candidates have their bytes on disk already and prefetch nothing.
        futures = {
            id(c): self._pool.submit(self._fetch_full, c["image_url"])
            for c, _ in kept
            if FILE_ID_KEY not in c
        }
        order = list(range(len(kept)))
        # Even a single candidate goes to the vision pass: it filters as well as orders, and
        # one wrong image confidently embedded is the exact complaint that added filtering.
        # The thumbnails are downscaled first: at full size (up to 512 KB each, eight of them)
        # one rank call is a multi-thousand-token multimodal prefill on the shared engine, and
        # the verdict is no better for the extra pixels. 256px matches what the cached-thumb
        # path already feeds the ranking.
        if self.ranker is not None and kept:
            with contextlib.suppress(Exception):  # a failed vision pass keeps the funnel order
                order = self.ranker.rank(query, [self._rank_thumb(t) for _, t in kept])
        winners, chosen = self._persist_winners(order, kept, futures, need)
        for key, future in futures.items():
            if key not in chosen:
                future.cancel()
        return winners

    def _persist_winners(
        self,
        order: list[int],
        kept: list[tuple[dict[str, str], bytes]],
        futures: dict[int, Future],
        need: int,
    ) -> tuple[list[dict[str, str]], set[int]]:
        """Takes candidates in verdict order until enough are stored.

        Args:
            order (List[int]): Indices into ``kept``, best first.
            kept (List[Tuple[Dict[str, str], bytes]]): Candidates with thumbnails.
            futures (Dict[int, Future]): Prefetched full downloads keyed by candidate identity.
            need (int): How many winners to return.

        Returns:
            Tuple[List[Dict[str, str]], Set[int]]: The winners and the identities consumed.
        """
        winners: list[dict[str, str]] = []
        chosen = set()
        for index in order:
            if len(winners) >= need:
                break
            cand, thumb = kept[index]
            chosen.add(id(cand))
            if FILE_ID_KEY in cand:
                winners.append({FILE_ID_KEY: cand[FILE_ID_KEY], "title": cand["title"]})
                continue
            payload = futures[id(cand)].result()
            if payload is None:
                continue
            try:
                file_id = self.store.persist(
                    cand["image_url"],
                    payload,
                    cand["title"],
                    self._thumb_hash(thumb),
                    require_decodable=True,
                )
            except UndecodableImageError:
                continue
            winners.append({FILE_ID_KEY: file_id, "title": cand["title"]})
        return winners, chosen

    @staticmethod
    def _thumb_hash(thumb: bytes) -> int | None:
        """Hashes a thumbnail, or reports that it cannot be hashed.

        Args:
            thumb (bytes): The fetched thumbnail.

        Returns:
            Optional[int]: The perceptual hash, or None without Pillow or on a decode failure.
        """
        if Image is None:
            return None
        try:
            return phash64(Image.open(io.BytesIO(thumb)))
        except Exception:  # noqa: BLE001 - an undecodable thumbnail just has no hash
            return None

    @staticmethod
    def _shrink(payload: bytes, quality: int) -> bytes:
        """Re-encodes an image as a small JPEG, or returns it unchanged.

        Args:
            payload (bytes): The image body.
            quality (int): JPEG quality of the re-encode.

        Returns:
            bytes: A thumbnail-sized JPEG when Pillow can produce one, the original otherwise.
        """
        if Image is None:
            return payload
        try:
            small = Image.open(io.BytesIO(payload)).convert("RGB")
            small.thumbnail((THUMB_EDGE_PIXELS, THUMB_EDGE_PIXELS))
            out = io.BytesIO()
            small.save(out, format="JPEG", quality=quality)
            return out.getvalue()
        except Exception:  # noqa: BLE001 - any decode failure keeps the original bytes
            return payload

    def _fetch_thumbnails(
        self, candidates: list[dict[str, str]]
    ) -> list[tuple[dict[str, str], bytes]]:
        """Fetches candidate thumbnails in parallel, dropping the unfetchable.

        Args:
            candidates (List[Dict[str, str]]): The candidate pool.

        Returns:
            List[Tuple[Dict[str, str], bytes]]: Candidates paired with thumbnail bytes.
        """
        allow = frozenset({self.searxng.host}) if self.searxng.host else frozenset()

        def grab(cand: dict[str, str]) -> bytes | None:
            if FILE_ID_KEY in cand:
                try:
                    payload = pathlib.Path(self.store.path(cand[FILE_ID_KEY])).read_bytes()
                except OSError:
                    return None
                return self._shrink(payload, 85)
            try:
                return self.fetcher.fetch(
                    cand["thumb_url"],
                    THUMB_MAX_BYTES,
                    THUMB_TIMEOUT_SECONDS,
                    allow_hosts=allow,
                )
            except Exception:  # noqa: BLE001 - any refusal or failure just drops the candidate
                return None

        fetched = list(self._pool.map(grab, candidates))
        return [(c, t) for c, t in zip(candidates, fetched, strict=False) if t]

    @staticmethod
    def _rank_thumb(payload: bytes) -> bytes:
        """Downscales a thumbnail for the vision rank call.

        Args:
            payload (bytes): The fetched thumbnail.

        Returns:
            bytes: A 256px JPEG when Pillow can produce one, the original bytes otherwise.
        """
        return ImageSearchService._shrink(payload, 80)

    def _fetch_full(self, url: str) -> bytes | None:
        """Fetches a full-size image with no SSRF exemptions at all.

        Args:
            url (str): The original image URL.

        Returns:
            Optional[bytes]: The body, or None on any refusal or failure.
        """
        try:
            return self.fetcher.fetch(url, FULL_MAX_BYTES, FULL_TIMEOUT_SECONDS)
        except Exception:  # noqa: BLE001 - any refusal or failure means no bytes
            return None

    def _prefilter(
        self, query: str, thumbs: list[tuple[dict[str, str], bytes]], keep: int = RANK_CANDIDATES
    ) -> list[tuple[dict[str, str], bytes]]:
        """Keeps the SigLIP top candidates, or the first few when SigLIP is unavailable.

        Args:
            query (str): The search text.
            thumbs (List[Tuple[Dict[str, str], bytes]]): Candidates with thumbnails.
            keep (int): Size of the shortlist; grows with a user-requested count.

        Returns:
            List[Tuple[Dict[str, str], bytes]]: At most ``keep`` best candidates.
        """
        if self.siglip is None or len(thumbs) <= keep:
            return thumbs[:keep]
        try:
            scores = self.siglip.score(query, [t for _, t in thumbs])
        except Exception:  # noqa: BLE001 - a failing SigLIP only loses the pre-filter
            return thumbs[:keep]
        ranked = sorted(zip(scores, range(len(thumbs)), strict=False), key=lambda p: -p[0])
        return [thumbs[i] for _, i in ranked[:keep]]

    @staticmethod
    def _collapse(thumbs: list[tuple[dict[str, str], bytes]]) -> list[tuple[dict[str, str], bytes]]:
        """Merges visual near-duplicates by perceptual hash.

        Args:
            thumbs (List[Tuple[Dict[str, str], bytes]]): Candidates with thumbnails.

        Returns:
            List[Tuple[Dict[str, str], bytes]]: With near-duplicates (Hamming distance at
                most ``PHASH_HAMMING_MAX``) collapsed to their first representative. Without
                Pillow, returned unchanged.
        """
        if Image is None:
            return thumbs
        kept: list[tuple[dict[str, str], bytes]] = []
        hashes: list[int] = []
        for cand, thumb in thumbs:
            try:
                candidate_hash = phash64(Image.open(io.BytesIO(thumb)))
            except Exception:  # noqa: BLE001 - an undecodable thumbnail is kept, unhashed
                kept.append((cand, thumb))
                hashes.append(-1)
                continue
            if any(h >= 0 and hamming(h, candidate_hash) <= PHASH_HAMMING_MAX for h in hashes):
                continue
            kept.append((cand, thumb))
            hashes.append(candidate_hash)
        return kept


def build_service() -> ImageSearchService:
    """Wires the service from environment configuration.

    Returns:
        ImageSearchService: Ready to serve.
    """
    data_dir = os.environ.get(DATA_DIR_ENV, "/config/data")
    searxng = SearxngClient(os.environ.get(SEARXNG_URL_ENV, "http://dreamference-searxng:8080"))
    siglip_url = os.environ.get(SIGLIP_URL_ENV, "")
    vision_url = os.environ.get(VISION_URL_ENV, "")
    vision_model = os.environ.get(VISION_MODEL_ENV, "")
    return ImageSearchService(
        store=ImageStore(data_dir),
        searxng=searxng,
        siglip=SiglipClient(siglip_url) if siglip_url else None,
        ranker=(
            VisionRanker(
                vision_url,
                vision_model,
                os.environ.get(VISION_KEY_ENV, ""),
                os.environ.get(VISION_CA_ENV, ""),
            )
            if vision_url and vision_model
            else None
        ),
    )


class _Handler(BaseHTTPRequestHandler):
    """The sidecar's request handler; ``serve`` binds the service and the secret to a subclass."""

    service: ImageSearchService
    expected: str

    def _drain_request(self) -> None:
        """Reads (a bounded part of) an unread request body before an error answer.

        Closing a socket with unread bytes makes Windows reset the connection, and the client
        then loses the answer (WinError 10053).
        """
        if getattr(self, "_body_consumed", False):
            return
        self._body_consumed = True
        try:
            pending = int(self.headers.get("Content-Length", 0))
        except ValueError:
            return
        # A body larger than the bound is refused unread: its sender may never finish it.
        if 0 < pending <= DRAIN_LIMIT_BYTES:
            self.rfile.read(pending)

    def _reply(self, status: int, body: dict[str, Any]) -> None:
        """Sends a JSON answer.

        Args:
            status (int): HTTP status code.
            body (Dict[str, Any]): The JSON document.
        """
        self._drain_request()
        encoded = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def _reply_meta(self, file_id: str) -> None:
        """Answers the metadata of one cached image.

        Args:
            file_id (str): The stored image's identifier.
        """
        row = self.service.store.lookup_id(file_id)
        if not row:
            self._reply(404, {"error": "unknown image"})
            return
        host = urllib.parse.urlparse(row["source_url"]).hostname or ""
        host = host.removeprefix("www.")
        self._reply(
            200,
            {"source_url": row["source_url"], "title": row["title"] or "", "host": host},
        )

    def _reply_image(self, file_id: str) -> None:
        """Sends one cached JPEG.

        Args:
            file_id (str): The stored image's identifier.
        """
        try:
            payload = pathlib.Path(self.service.store.path(file_id)).read_bytes()
        except OSError:
            payload = b""
        if not payload:
            self._reply(404, {"error": "unknown image"})
            return
        self.send_response(200)
        self.send_header("Content-Type", "image/jpeg")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Cache-Control", "public, max-age=604800, immutable")
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self) -> None:
        """Serves ``/health``, an image's metadata and an image."""
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path == HEALTH_PATH:
            self._reply(200, {"status": "ok"})
            return
        meta = re.fullmatch(r"/images/([0-9a-f]{16})\.json", parsed.path)
        if meta:
            self._reply_meta(meta.group(1))
            return
        match = re.fullmatch(r"/images/([0-9a-f]{16})\.jpg", parsed.path)
        if match:
            self._reply_image(match.group(1))
            return
        self._reply(404, {"error": "not found"})

    def _read_queries(self) -> tuple[list[str], int] | None:
        """Reads and validates a search request body.

        Returns:
            Optional[Tuple[List[str], int]]: The queries and the count, or None after the
                400 answer has been sent.
        """
        try:
            length = int(self.headers.get("Content-Length", 0))
        except ValueError:
            length = -1
        # A negative or huge length used to block the read until the client hung up, and one
        # that is not a number dropped the connection with no answer.
        if not 0 <= length <= MAX_REQUEST_BYTES:
            self._reply(400, {"error": "bad Content-Length"})
            return None
        raw = self.rfile.read(length)
        self._body_consumed = True
        body = json.loads(raw.decode() or "{}")
        queries = body.get("queries") or []
        if isinstance(queries, str):
            queries = [queries]
        queries = [q for q in queries if isinstance(q, str) and q.strip()][:5]
        if not queries:
            self._reply(400, {"error": "queries required"})
            return None
        try:
            count = int(body.get("count") or RESULT_COUNT)
        except (TypeError, ValueError):
            count = RESULT_COUNT
        return queries, count

    def do_POST(self) -> None:
        """Serves ``POST /search`` behind the shared-secret header."""
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path != SEARCH_PATH:
            self._reply(404, {"error": "not found"})
            return
        # No secret configured refuses every search rather than checking none.
        given = self.headers.get(AUTH_HEADER, "")
        if not self.expected or not hmac.compare_digest(given.encode(), self.expected.encode()):
            self._reply(403, {"error": "bad token"})
            return
        try:
            request = self._read_queries()
            if request is not None:
                self._reply(200, self.service.search(request[0], count=request[1]))
        except SearchUpstreamError as exc:
            self._reply(502, {"error": str(exc)[:200]})
        except Exception as exc:  # noqa: BLE001 - a tool call must answer, not hang the assistant
            self._reply(500, {"error": str(exc)[:200]})

    def log_message(self, fmt: str, *args: object) -> None:
        """Silences the default per-request access log.

        Args:
            fmt (str): Format string (unused).
            *args (object): Format arguments (unused).
        """


def serve(port: int = SERVICE_PORT, secret: str | None = None) -> None:
    """Runs the HTTP service until killed.

    Args:
        port (int): Port to listen on.
        secret (Optional[str]): Required value of the shared-secret header on /search; taken
            from the environment when not given. Image GETs carry no secret -- the browser is
            the caller there, and the ids are unguessable.
    """
    expected = secret or os.environ.get(SECRET_ENV, "")
    secret_file = os.environ.get(SECRET_FILE_ENV, "")
    if not expected and secret_file:
        # A native daemon keeps the secret in a file of its own, never in its environment.
        with contextlib.suppress(OSError):
            expected = pathlib.Path(secret_file).read_text().strip()
    service = build_service()

    def gc_loop() -> None:
        while True:
            time.sleep(GC_INTERVAL_SECONDS)
            with contextlib.suppress(Exception):  # a failed sweep is retried next hour
                service.store.collect_garbage()

    class Handler(_Handler):
        pass

    Handler.service = service
    Handler.expected = expected
    try:
        server = ThreadingHTTPServer(
            (os.environ.get(BIND_HOST_ENV, CONTAINER_BIND_HOST), port), Handler
        )
    except OSError as error:
        if error.errno != errno.EADDRINUSE:
            raise
        target = f"port {port} is already in use" if port else "no free port is left"
        raise OSError(
            error.errno, f"{target}. Stop the program that holds a port, then start again."
        ) from error

    with server:
        threading.Thread(target=gc_loop, daemon=True).start()
        server.serve_forever()


if __name__ == "__main__":
    serve()
