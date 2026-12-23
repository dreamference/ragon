"""The content boundary of the text logs (OBSERVABILITY O4), in force while telemetry is on.

A line then holds sizes, counts, times, ids and registered names, and no text from outside. The
formatter makes such lines and this sink checks each one again. Rust has the same rules in
`ragon-rs/log/src/content.rs`; both run `ragon-rs/vectors/logging/content-free.json`.
"""

import re
import time
from collections.abc import Callable
from typing import Final

from dreamference.config.log_sink import LogSink

# The components of ragon-rs/vectors/logging/components.txt, which an installed package lacks.
COMPONENTS: Final[frozenset[str]] = frozenset(
    {
        "admin",
        "launcher",
        "app",
        "app-server",
        "web",
        "engine",
        "sglang",
        "gate",
        "night",
        "job",
        "swe-bench",
        "forge",
        "sync",
        "chat",
        "signal",
        "matrix",
        "remote",
        "relay",
        "monitor",
        "code-index",
        "primary-watchdog",
        "automations",
        "docs-index",
        "search",
        "google",
        "stt",
        "images",
        "fleet",
        "gpu-holds",
        "audit",
        "mcp",
        "installer",
        "codex",
    }
)
# A number, a marker, a version or digest, a name or id of one word, the loopback address;
# short, so that no encoded text is one.
_VALUE: Final[str] = (
    r"(?:-?[0-9]+(?:\.[0-9]+)?|\[[a-z]+\]|v?[0-9][A-Za-z0-9.+:_-]{0,39}|sha256:[0-9a-f]{64}"
    r"|[A-Za-z_][A-Za-z0-9_-]{0,36}|::1)"
)
# The message, and `site`, which repeats one: a literal of the source, never a value.
_MESSAGE: Final[str] = r"[a-z0-9][a-z0-9 _.:/-]{0,119}"
_VALUE_RE = re.compile(_VALUE)
_LINE_RE = re.compile(
    r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]{3}Z ([a-z][a-z0-9-]*) "
    rf"(?:ERROR|WARN|INFO|DEBUG|TRACE) {_MESSAGE}"
    rf"(?: site=\"{_MESSAGE}\"| [a-z][a-z0-9_]*={_VALUE})*"
)


class LogContentGuard:
    """A sink that lets only content-free lines through; any other is replaced by its size."""

    def __init__(
        self, component: str, sink: LogSink, clock: Callable[[], float] = time.time
    ) -> None:
        """Stand in front of a sink.

        Args:
            component: The component whose lines these are.
            sink: Where the lines go.
            clock: Wall clock, for the line that replaces a refused one.
        """
        self.component = component
        self.sink = sink
        self.clock = clock

    @staticmethod
    def allows_value(value: str) -> bool:
        """Return whether a written value may stand in a content-free line."""
        return _VALUE_RE.fullmatch(value) is not None

    @staticmethod
    def allows(line: str) -> bool:
        """Return whether this is a registered component's line whose every value is content-free."""
        found = _LINE_RE.fullmatch(line)
        return found is not None and found[1] in COMPONENTS

    def write(self, line: str) -> None:
        """Write one line, or its size when it may hold content.

        Args:
            line: The line without its newline.
        """
        if not self.allows(line):
            from dreamference.config.log_line_formatter import LogLineFormatter

            size = len(line.encode("utf-8", "surrogatepass"))
            at = LogLineFormatter.timestamp(self.clock())
            line = f"{at} {self.component} WARN log line refused reason=content bytes={size}"
        self.sink.write(line)

    def close(self) -> None:
        """Close the sink."""
        self.sink.close()
