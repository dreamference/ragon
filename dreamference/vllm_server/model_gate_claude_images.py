"""An image given by URL on Claude's Messages API: the node fetches it (RAGON_CLAUDE_API CL-21).

Copied beside `model_gate_service.py` into the gate's container (standard library only) and loaded
only while `[features] claude_api` is on. The gate stands inside the user's network, and the URL is
another program's word: only public addresses are asked, the address that was checked is the one
connected to, and every redirect is checked anew. At `/airgapped on` nothing is asked at all, a name
server included. The engine gets the image as data and never the URL.
"""

import asyncio
import base64
import functools
import importlib
import ipaddress
import socket
import ssl
import urllib.parse
from collections import Counter
from typing import Any, Final

try:
    claude = importlib.import_module("dreamference.vllm_server.model_gate_claude")
    claude_access = importlib.import_module("dreamference.vllm_server.model_gate_claude_access")
except ImportError:
    claude = importlib.import_module("model_gate_claude")
    claude_access = importlib.import_module("model_gate_claude_access")
ClaudeError = claude.ClaudeError
ClaudeAccess = claude_access.ModelGateClaudeAccess

# ragon-fetch's limits for a page: `MAX_DOWNLOAD_BYTES` and its redirects.
IMAGE_LIMIT: Final[int] = 5 << 20
MOST_REDIRECTS: Final[int] = 10
CONNECT_TIMEOUT_S: Final[float] = 10.0
# For all images of one request, its client waiting for the answer.
FETCH_TIMEOUT_S: Final[float] = 60.0
# Downloads at a time for the whole gate, whose container has little memory.
MOST_AT_ONCE: Final[int] = 4
HEAD_LIMIT: Final[int] = 1 << 16
SHOWN: Final[int] = 200

HTTPS: Final[str] = "https"
PORTS: Final[dict[str, int]] = {"http": 80, HTTPS: 443}
DATA_URL: Final[str] = "data:"
SHORTEST_HEAD: Final[str] = f"{DATA_URL}image/png;base64,"
GIF_DATA: Final[str] = f"{DATA_URL}{claude.GIF_TYPE};"
END: Final[bytes] = b"\r\n"
ASCII_END: Final[int] = 0x80
HTTP_OK: Final[int] = 200
IPV6_MARK: Final[str] = ":"
CHUNKED: Final[str] = "chunked"
LENGTH: Final[str] = "content-length"
REDIRECTS: Final[tuple[int, ...]] = (301, 302, 303, 307, 308)
WEBP_AT: Final[int] = 8
MAGIC: Final[tuple[tuple[bytes, str], ...]] = (
    (b"\xff\xd8\xff", "image/jpeg"),
    (b"\x89PNG\r\n\x1a\n", "image/png"),
    (b"GIF87a", claude.GIF_TYPE),
    (b"GIF89a", claude.GIF_TYPE),
)
# IPv6 addresses that carry an IPv4 one: a translator or a tunnel would take them to that address.
# The last network is the old site-local one, which Python counts as global.
NAT64: Final[ipaddress.IPv6Network] = ipaddress.IPv6Network("64:ff9b::/96")
NOT_PUBLIC: Final[tuple[ipaddress.IPv6Network, ...]] = (
    ipaddress.IPv6Network("64:ff9b:1::/48"),
    ipaddress.IPv6Network("2001::/32"),
    ipaddress.IPv6Network("2002::/16"),
    ipaddress.IPv6Network("fec0::/10"),
)

AIRGAPPED: Final[str] = (
    "This node's air-gap level is on (`/airgapped on`), so it fetches no image by URL. Send the "
    "image as base64 data."
)
NO_GIF: Final[str] = (
    "messages: This node does not take GIF images. Send the image as JPEG, PNG or WebP."
)
UNKNOWN: Final[str] = (
    "This node could not read its air-gap level, so it fetches no image by URL. Send the image as "
    "base64 data."
)


class ModelGateClaudeImages:
    """Fetches the images a request names by URL."""

    def __init__(self, auth: Any) -> None:  # noqa: ANN401 - the gate's `ModelGateAuth`
        """Set up the downloads of one gate.

        Args:
            auth: The gate's credential check, which reaches the accounts service for the level.
        """
        self.auth = auth
        self.turns = asyncio.Semaphore(MOST_AT_ONCE)

    @classmethod
    def shown(cls, chat: dict[str, Any]) -> list[dict[str, str]]:
        """Every image of a chat request, in its order."""
        return [
            part[claude.IMAGE_URL]
            for message in chat["messages"]
            if isinstance(message["content"], list)
            for part in message["content"]
            if part["type"] == claude.IMAGE_URL
        ]

    @classmethod
    def refuse_gif(cls, chat: dict[str, Any]) -> None:
        """Raises for an image sent as a GIF: neither the gate nor the engine has a decoder for it.

        Its bytes are not looked at, so a broken file ends here too.
        """
        if any(image["url"].startswith(GIF_DATA) for image in cls.shown(chat)):
            raise ClaudeError(claude.INVALID, NO_GIF)

    async def fill(self, chat: dict[str, Any], fetched: dict[str, str]) -> None:
        """Puts the data of every image in place of its URL.

        All images together, those sent as data too, may be as large as a request may be.

        Args:
            chat: The engine's request, complete but for these images. It is changed.
            fetched: The data URL of each URL this request had fetched before. It is added to.

        Raises:
            ClaudeError: The images are too large together, the air gap is on, or an image cannot
                be fetched under the rules.
        """
        images = self.shown(chat)
        self.put(images, fetched)
        urls = [image["url"] for image in images]
        places = Counter(url for url in urls if not url.startswith(DATA_URL))
        room = claude.BODY_LIMIT - sum(len(url) for url in urls if url not in places)
        if room < 0:
            raise self.too_large()
        if not places:
            return
        level = await ClaudeAccess.level(self.auth)
        if level != claude_access.LEVEL_OFF:
            raise ClaudeError(
                claude.INVALID, AIRGAPPED if level == claude_access.LEVEL_ON else UNKNOWN
            )
        try:
            async with asyncio.timeout(FETCH_TIMEOUT_S):
                await self.fetch_all(places, room, fetched)
        except TimeoutError:
            raise ClaudeError(
                claude.INVALID,
                f"messages: the images given by URL took longer than {FETCH_TIMEOUT_S:.0f} s",
            ) from None
        self.put(images, fetched)

    @classmethod
    def put(cls, images: list[dict[str, str]], fetched: dict[str, str]) -> None:
        """Puts the data that is known in place of its URL."""
        for image in images:
            image["url"] = fetched.get(image["url"], image["url"])

    @classmethod
    def too_large(cls) -> Exception:
        """The error for images that are more together than a request may be."""
        return ClaudeError(claude.TOO_LARGE, "Request exceeds the maximum size")

    async def fetch_all(self, places: Counter[str], room: int, fetched: dict[str, str]) -> None:
        """Fetches each different URL once; what the engine is sent counts for every place.

        Args:
            places: In how many places each URL is.
            room: How long the data URLs of all places may be together.
            fetched: Gets the data URL of each URL.
        """
        for url, count in places.items():
            # Base64 makes four characters of three bytes.
            most = (room // count - len(SHORTEST_HEAD)) // 4 * 3
            if most <= 0:
                raise self.too_large()
            async with self.turns:
                data = await self.fetch(url, most)
                shown = f"data:{self.kind(data)};base64,{base64.b64encode(data).decode()}"
            room -= count * len(shown)
            if room < 0:
                raise self.too_large()
            fetched[url] = shown

    async def fetch(self, url: str, most: int) -> bytes:
        """One image's bytes, its redirects followed; `most` is what the request has room for."""
        at, told = url, ""
        for _ in range(MOST_REDIRECTS + 1):
            try:
                at = self.join(at, told)
                target = self.target(at)
            except ValueError as error:
                raise self.refusal(url, str(error)) from None
            try:
                status, told, data = await self.ask(target, min(most, IMAGE_LIMIT))
            except (OSError, ValueError, EOFError, asyncio.LimitOverrunError):
                raise self.refusal(url, "its server did not give a usable answer") from None
            if status in REDIRECTS and told:
                continue
            if status != HTTP_OK:
                raise self.refusal(url, f"its server answered {status}")
            if data is None and most < IMAGE_LIMIT:
                raise self.too_large()
            if data is None:
                raise self.refusal(url, f"it is larger than {IMAGE_LIMIT >> 20} MB")
            kind = self.kind(data)
            if kind == claude.GIF_TYPE:
                raise ClaudeError(claude.INVALID, NO_GIF)
            if not kind:
                raise self.refusal(url, "it is not a JPEG, PNG or WebP image")
            return data
        raise self.refusal(url, "it redirects too often")

    @classmethod
    def refusal(cls, url: str, why: str) -> Exception:
        """The error for an image that was not fetched; a URL's query may be a secret."""
        return ClaudeError(
            claude.INVALID,
            f"messages: the image at {url.partition('?')[0][:SHOWN]} could not be fetched: {why}",
        )

    @classmethod
    def join(cls, at: str, told: str) -> str:
        """Where a redirect leads; raises ValueError with the reason when it is no address.

        Args:
            at: The URL that was asked.
            told: Its answer's `Location` as `head` read it, one character for each byte.
        """
        sent = told.encode("latin-1")
        try:
            place = sent.decode("utf-8")
        except UnicodeDecodeError:
            # In no encoding we know: the same bytes are asked for.
            place = "".join(chr(byte) if byte < ASCII_END else f"%{byte:02X}" for byte in sent)
        try:
            return urllib.parse.urljoin(at, place)
        except ValueError:
            raise ValueError("it is not a valid URL") from None

    @classmethod
    def target(cls, url: str) -> urllib.parse.SplitResult:
        """A URL's parts, its host in ASCII; raises ValueError with the reason when it has none."""
        try:
            parts = urllib.parse.urlsplit(url)
            port = parts.port
            if port == 0:  # No server has it, and it does not stand for the scheme's own.
                raise ValueError
            host = (parts.hostname or "").encode("idna").decode("ascii")
        except ValueError:
            raise ValueError("it is not a valid URL") from None
        if parts.scheme not in PORTS or not host:
            raise ValueError("only http and https URLs are fetched")
        if parts.username is not None or parts.password is not None:
            raise ValueError("a URL with a user name or a password is not fetched")
        shown = f"[{host}]" if IPV6_MARK in host else host
        return parts._replace(
            netloc=shown if port is None else f"{shown}:{port}",
            path=urllib.parse.quote(parts.path or "/", safe="/%:@!$&'()*+,;=~"),
            query=urllib.parse.quote(parts.query, safe="/%:@!$&'()*+,;=~?"),
        )

    # -- where it may connect ------------------------------------------------------------------

    @classmethod
    def is_public(cls, text: str) -> bool:
        """Whether an address is on the open internet, and not on this machine's networks."""
        address = ipaddress.ip_address(text.partition("%")[0])
        if isinstance(address, ipaddress.IPv6Address):
            if any(address in network for network in NOT_PUBLIC):
                return False
            if address in NAT64:
                address = ipaddress.IPv4Address(int(address) & 0xFFFFFFFF)
            else:
                address = address.ipv4_mapped or address
        return (
            address.is_global
            and not address.is_multicast
            and not address.is_reserved
            and not ClaudeAccess.is_local(str(address))
        )

    @classmethod
    async def resolve(cls, host: str, port: int) -> list[str]:
        """The addresses of a host."""
        loop = asyncio.get_running_loop()
        found = await loop.getaddrinfo(host, port, type=socket.SOCK_STREAM)
        return list(dict.fromkeys(str(entry[4][0]) for entry in found))

    @classmethod
    async def dial(
        cls, address: str, port: int, name: str | None
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """Connects to an address; with a name over TLS, the certificate checked for that name."""
        tls = cls.trusted() if name else None
        return await asyncio.open_connection(
            address, port, ssl=tls, server_hostname=name, limit=HEAD_LIMIT
        )

    @classmethod
    @functools.cache
    def trusted(cls) -> ssl.SSLContext:
        """The system's certificate authorities."""
        return ssl.create_default_context()

    @classmethod
    async def connect(
        cls, target: urllib.parse.SplitResult
    ) -> tuple[asyncio.StreamReader, asyncio.StreamWriter]:
        """A connection to a URL's host; raises OSError when it has none that may be used.

        One address that is not public refuses the host, whatever its others are. The caller says
        the same for every reason, so that nobody can map the node's network by asking.
        """
        host = target.hostname or ""
        port = PORTS[target.scheme] if target.port is None else target.port
        addresses = await cls.resolve(host, port)
        if not all(map(cls.is_public, addresses)):
            raise OSError("not a public address")
        for address in addresses:
            try:
                return await asyncio.wait_for(
                    cls.dial(address, port, host if target.scheme == HTTPS else None),
                    CONNECT_TIMEOUT_S,
                )
            except OSError:
                continue
        raise OSError("no address answered")

    # -- the answer ----------------------------------------------------------------------------

    @classmethod
    async def ask(
        cls, target: urllib.parse.SplitResult, limit: int
    ) -> tuple[int, str, bytes | None]:
        """One GET: its status, its `Location` and its body; None for a body over the limit."""
        reader, writer = await cls.connect(target)
        try:
            path = target.path + (f"?{target.query}" if target.query else "")
            writer.write(
                f"GET {path} HTTP/1.1\r\nHost: {target.netloc}\r\n"
                "User-Agent: Mozilla/5.0 (compatible; Ragon)\r\n"
                f"Accept: {', '.join(claude.IMAGE_TYPES)}\r\nAccept-Encoding: identity\r\n"
                "Connection: close\r\n\r\n".encode("ascii")
            )
            await writer.drain()
            status, headers = await cls.head(reader)
            while status < HTTP_OK:  # 103 and its like come before the answer.
                status, headers = await cls.head(reader)
            if status != HTTP_OK:
                return status, headers.get("location", ""), b""
            return status, "", await cls.body(reader, headers, limit)
        finally:
            writer.close()

    @classmethod
    async def head(cls, reader: asyncio.StreamReader) -> tuple[int, dict[str, str]]:
        """An answer's status and headers."""
        first, *lines = (await reader.readuntil(END + END)).decode("latin-1").split("\r\n")
        version, status = first.split(" ", 2)[:2]
        if not version.startswith("HTTP/1."):
            raise ValueError("not HTTP")
        pairs = (line.partition(":") for line in lines if line)
        return int(status), {name.strip().lower(): value.strip() for name, _, value in pairs}

    @classmethod
    async def body(
        cls, reader: asyncio.StreamReader, headers: dict[str, str], limit: int
    ) -> bytes | None:
        """An answer's body, None when it is over the limit; raises when it breaks off."""
        if CHUNKED in headers.get("transfer-encoding", "").lower():
            return await cls.chunks(reader, limit)
        if LENGTH in headers:
            length = int(headers[LENGTH])
            return await reader.readexactly(length) if length <= limit else None
        data = bytearray()
        while piece := await reader.read(HEAD_LIMIT):
            data += piece
            if len(data) > limit:
                return None
        return bytes(data)

    @classmethod
    async def chunks(cls, reader: asyncio.StreamReader, limit: int) -> bytes | None:
        """A chunked body, None when it is over the limit."""
        data = bytearray()
        while size := int((await reader.readuntil(END)).partition(b";")[0], 16):
            if len(data) + size > limit:
                return None
            data += (await reader.readexactly(size + len(END)))[:size]
        return bytes(data)

    @classmethod
    def kind(cls, data: bytes) -> str:
        """An image's media type by its first bytes, whatever its server calls it; else empty."""
        if data.startswith(b"RIFF") and data.startswith(b"WEBP", WEBP_AT):
            return "image/webp"
        return next((media for magic, media in MAGIC if data.startswith(magic)), "")
