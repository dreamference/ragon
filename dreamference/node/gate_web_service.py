"""Web search, fetch and the air-gap level for the model gate's Messages API.

(RAGON_CLAUDE_API §5.4, CL-45, and §8, CL-50.)

The gate runs in a container without `ragon-search`, `ragon-fetch` or the air-gap level, so this
user service runs them for it. It listens on a Unix socket in the folder only this user and the
gate's container can open, answers one JSON line to one JSON line, and exists only while
`[features] claude_api` is on. Every request asks for the air-gap level anew, a fetch reaches public
addresses only (`ragon-fetch --public-only`), and a failure's details stay in this service's log:
whoever calls the API is told the kind of failure, not what the node's network looks like.
"""

import asyncio
import json
import re
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any, Final

from dreamference.config.unit_log_directives import UnitLogDirectives
from dreamference.mcp_server.web_tools import AIRGAPPED_ON, WebTools

UNIT: Final[str] = "ragon-gate-web.service"
SOCKET: Final[str] = "web.sock"
SYSTEMCTL_TIMEOUT_S: Final[float] = 60.0
REQUEST_TIMEOUT_S: Final[float] = 10.0
# The programs one request each; more wait here, so a client cannot fill the node with them.
AT_ONCE: Final[int] = 4
LINE_LIMIT: Final[int] = 1 << 16
MOST_RESULTS: Final[int] = 50

SEARCH: Final[str] = "web_search"
FETCH: Final[str] = "web_fetch"
LEVEL: Final[str] = "level"
EMPTY: Final[str] = "empty query"

UNAVAILABLE: Final[str] = "unavailable"
INVALID: Final[str] = "invalid_tool_input"
NOT_ALLOWED: Final[str] = "url_not_allowed"
NOT_ACCESSIBLE: Final[str] = "url_not_accessible"
UNSUPPORTED: Final[str] = "unsupported_content_type"
AIRGAPPED: Final[str] = (
    "Web access is off on this node: its air-gap level is on (`/airgapped on`), so nothing was "
    "sent. Only the node's user can change that."
)
NO_ANSWER: Final[str] = "The node's web service could not run this."
NO_SEARCH: Final[str] = "The node's search service did not answer."
PRIVATE: Final[str] = "The node fetches public addresses only."
NOT_TEXT: Final[str] = "not text: "
FAILED: Final[str] = "request failed: "
HTTP_STATUS: Final[re.Pattern[str]] = re.compile(r"request failed: HTTP (\d{3}) ")


class GateWebService:
    """The service the gate asks, and its systemd user unit."""

    # -- the unit ------------------------------------------------------------------------------

    @classmethod
    def socket_path(cls) -> Path:
        """The socket, in the gate's writable folder (`ModelGate.runtime_mounts`)."""
        from dreamference.vllm_server.model_gate import GATE_DIR, RUNTIME_DIR

        return GATE_DIR / RUNTIME_DIR / SOCKET

    @classmethod
    def unit_dir(cls) -> Path:
        """The user's systemd units, `~/.config/systemd/user`."""
        return Path("~/.config/systemd/user").expanduser()

    @classmethod
    def unit_text(cls) -> str:
        """The unit: this interpreter runs the service."""
        return (
            "[Unit]\n"
            "Description=Ragon web search and fetch for the model gate\n"
            "After=network-online.target\n\n"
            "[Service]\n"
            + UnitLogDirectives.block("gate")
            + f"ExecStart={sys.executable} -m dreamference.node.gate_web_service\n"
            "Restart=on-failure\n"
            "RestartSec=10\n"
            "MemoryMax=512M\n\n"
            "[Install]\n"
            "WantedBy=default.target\n"
        )

    @classmethod
    def systemctl(cls, *args: str) -> int:
        """Runs `systemctl --user`; its exit status, 1 when it could not run."""
        try:
            return subprocess.run(
                ["systemctl", "--user", *args],
                capture_output=True,
                timeout=SYSTEMCTL_TIMEOUT_S,
                check=False,
            ).returncode
        except (OSError, subprocess.SubprocessError):
            return 1

    @classmethod
    def ensure_running(cls) -> bool:
        """Writes the unit, enables it and restarts it: after an update its package is new.

        Returns:
            bool: True when systemd accepted the start.
        """
        if shutil.which("systemctl") is None:
            print(  # noqa: T201 - console output of server start
                "⚠️  No systemd here: run `python -m dreamference.node.gate_web_service` for web "
                "search and fetch in the Messages API."
            )
            return False
        folder = cls.unit_dir()
        folder.mkdir(parents=True, exist_ok=True)
        unit = folder / UNIT
        text = cls.unit_text()
        if not unit.is_file() or unit.read_text(encoding="utf-8") != text:
            unit.write_text(text, encoding="utf-8")
            cls.systemctl("daemon-reload")
        started = cls.systemctl("enable", UNIT) == 0 and cls.systemctl("restart", UNIT) == 0
        if not started:
            print(  # noqa: T201 - console output of server start
                f"⚠️  The gate's web service did not start: systemctl --user status {UNIT}"
            )
        return started

    @classmethod
    def stop(cls) -> bool:
        """Stops and disables the unit with the gate it answers.

        Returns:
            bool: True when there was no unit or systemd accepted the stop.
        """
        if shutil.which("systemctl") is None or not (cls.unit_dir() / UNIT).is_file():
            return True
        return cls.systemctl("disable", "--now", UNIT) == 0

    # -- the answers ---------------------------------------------------------------------------

    @classmethod
    def answer(cls, asked: object) -> dict[str, Any]:
        """The answer to one request.

        Args:
            asked: `{"tool": "web_search", "query", "max_results"}`,
                `{"tool": "web_fetch", "url", "max_chars"}` or `{"tool": "level"}`.

        Returns:
            dict[str, Any]: What the program printed, or `error_code` (the API's) and `message`.
        """
        record = asked if isinstance(asked, dict) else {}
        if record.get("tool") == LEVEL:
            return {LEVEL: WebTools.airgapped_level()}
        query, url = record.get("query"), record.get("url")
        if record.get("tool") == SEARCH and isinstance(query, str):
            most = record.get("max_results")
            wanted = min(most, MOST_RESULTS) if type(most) is int else MOST_RESULTS
            return cls.told(WebTools.search(query, wanted), cls.search_failure)
        if record.get("tool") == FETCH and isinstance(url, str):
            most = record.get("max_chars")
            limit = {"max_chars": most} if type(most) is int else {}
            return cls.told(WebTools.fetch(url, public_only=True, **limit), cls.fetch_failure)
        return {"error_code": INVALID, "message": "This is not a search or a fetch."}

    @classmethod
    def told(cls, outcome: dict[str, Any], failure: Any) -> dict[str, Any]:  # noqa: ANN401 - a classmethod
        """An outcome for the gate; a failure's own words go to the log only."""
        if outcome.get("airgapped") == AIRGAPPED_ON:
            return {"error_code": UNAVAILABLE, "message": AIRGAPPED}
        error = outcome.get("error")
        if error is None:
            return outcome
        code, message = failure(outcome, str(error))
        cls.log(f"{code}: {str(error)[:300]!r}")
        return {"error_code": code, "message": message}

    @classmethod
    def search_failure(cls, _outcome: dict[str, Any], error: str) -> tuple[str, str]:
        """The API's code and a sentence for a search that failed."""
        return (INVALID, "The query is empty.") if error == EMPTY else (UNAVAILABLE, NO_SEARCH)

    @classmethod
    def fetch_failure(cls, outcome: dict[str, Any], error: str) -> tuple[str, str]:
        """The API's code and a sentence for a fetch that failed."""
        if outcome.get("not_public") is True:
            return NOT_ALLOWED, PRIVATE
        if error.startswith(NOT_TEXT):
            return UNSUPPORTED, "The address does not answer with text."
        if status := HTTP_STATUS.match(error):
            return NOT_ACCESSIBLE, f"The page answered HTTP {status[1]}."
        if error.startswith(FAILED):
            return NOT_ACCESSIBLE, "The page could not be reached."
        if error.startswith(("Only http and https", "URL has no host")):
            return INVALID, "Only http and https addresses can be fetched."
        return UNAVAILABLE, NO_ANSWER

    @classmethod
    def log(cls, line: str) -> None:
        """Writes one line to stderr (the journal under systemd)."""
        sys.stderr.write(line + "\n")
        sys.stderr.flush()

    # -- the socket ----------------------------------------------------------------------------

    @classmethod
    async def serve(cls, path: Path) -> asyncio.Server:
        """Listens on `path`, open to this user only."""
        turn = asyncio.Semaphore(AT_ONCE)
        quick = asyncio.Semaphore(AT_ONCE)  # The level never waits for a slow page.

        async def one(reader: asyncio.StreamReader, writer: asyncio.StreamWriter) -> None:
            try:
                line = await asyncio.wait_for(reader.readline(), REQUEST_TIMEOUT_S)
                asked = json.loads(line)
                level = isinstance(asked, dict) and asked.get("tool") == LEVEL
                async with quick if level else turn:
                    told = await asyncio.to_thread(cls.answer, asked)
                writer.write(json.dumps(told).encode("utf-8") + b"\n")
                await writer.drain()
            except (OSError, ValueError, TimeoutError) as error:
                cls.log(f"a request was not answered: {type(error).__name__}")
            finally:
                writer.close()

        path.parent.mkdir(parents=True, mode=0o700, exist_ok=True)
        server = await asyncio.start_unix_server(one, str(path), limit=LINE_LIMIT)
        path.chmod(0o600)
        return server

    @classmethod
    async def run(cls) -> None:
        """Serves until the process ends."""
        server = await cls.serve(cls.socket_path())
        cls.log("web service ready")
        async with server:
            await server.serve_forever()


if __name__ == "__main__":
    asyncio.run(GateWebService.run())
