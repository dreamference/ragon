# ruff: noqa: PLR2004 - field kinds, levels and byte widths are the spec's literals
"""`setup_logging(component)`: called once per entry point; the process's writer is `ragon_log`."""

import contextlib
import os
import secrets
import time
from collections.abc import Iterator, Mapping
from importlib import metadata
from pathlib import Path
from typing import Final

from dreamference.config.log_field import LogField
from dreamference.config.log_file_sink import LogFileSink
from dreamference.config.log_level_spec import LogLevelSpec
from dreamference.config.log_redactor import LogRedactor
from dreamference.config.log_sink import LogSink
from dreamference.config.log_stream_sink import LogStreamSink
from dreamference.config.log_writer import LogWriter

ragon_log = LogWriter()

# How long the end of a command waits for the telemetry writer: the process ends right after it.
_LAST_FLUSH_S: Final[float] = 0.25


def state_logs_dir(environ: Mapping[str, str] | None = None) -> Path:
    """Return `~/.local/state/dreamference/logs` (`$XDG_STATE_HOME`), LOGGING §3.2."""
    env = os.environ if environ is None else environ
    base = env.get("XDG_STATE_HOME") or str(Path.home() / ".local" / "state")
    return Path(base) / "dreamference" / "logs"


def log_salt(directory: Path) -> bytes:
    """Return the machine's pseudonym salt, made on first use (mode 0600, never leaves the machine)."""
    path = directory.parent / "log-salt"
    try:
        return bytes.fromhex(path.read_text().strip())
    except (OSError, ValueError):
        pass
    salt = secrets.token_bytes(32)
    try:
        path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(fd, "w") as handle:
            handle.write(salt.hex())
    except OSError:
        pass
    return salt


def under_journald(environ: Mapping[str, str]) -> bool:
    """Whether `JOURNAL_STREAM` (`device:inode`) names the stream standard error is.

    A program that a service starts inherits the variable, also when its standard error goes elsewhere.
    """
    try:
        stderr = os.fstat(2)
    except OSError:  # closed
        return False
    return environ.get("JOURNAL_STREAM") == f"{stderr.st_dev}:{stderr.st_ino}"


def choose_sink(component: str, directory: Path, environ: Mapping[str, str]) -> LogSink:
    """Pick the one sink of §3.1: journald and Docker take stderr, everything else a file."""
    if under_journald(environ):
        return LogStreamSink(journald=True)
    if environ.get("RAGON_LOG_SINK") == "stderr" or Path("/.dockerenv").exists():
        return LogStreamSink()
    return LogFileSink(directory, component)


def setup_logging(
    component: str,
    spec: str | None = None,
    sink: LogSink | None = None,
    environ: Mapping[str, str] | None = None,
) -> LogWriter:
    """Configure the process's writer and write its `start` line; never raises.

    With `[features] telemetry` on, read here once, its lines hold no text from outside.

    Args:
        component: The component name (`ragon-rs/vectors/logging/components.txt`).
        spec: The level spec; the config's `log_level` (and `RAGON_LOG`) when None.
        sink: A sink for tests; chosen by the process kind when None.
        environ: The environment; `os.environ` when None.

    Returns:
        The writer, also available as `ragon_log`.
    """
    env = os.environ if environ is None else environ
    try:
        if spec is None:
            spec = env.get("RAGON_LOG", "").strip()
            if not spec:
                from dreamference.config.dreamference_config import DreamferenceConfig

                spec = DreamferenceConfig().log_level
        directory = state_logs_dir(env)
        redactor = LogRedactor.for_machine(log_salt(directory))
        chosen = sink or choose_sink(component, directory, env)
        ragon_log.configure(
            component,
            LogLevelSpec.parse(spec),
            chosen,
            redactor,
            content_free=telemetry_enabled(env),
        )
        try:
            version = metadata.version("dreamference")
        except metadata.PackageNotFoundError:
            version = "unknown"
        ragon_log.info(
            "start",
            LogField.version(version=version),
            LogField.count(pid=os.getpid(), log_format=1),
        )
    except Exception:  # noqa: BLE001, S110 - logging never stops an entry point
        pass
    return ragon_log


def telemetry_enabled(environ: Mapping[str, str] | None = None) -> bool:
    """Whether `[features] telemetry` is on in the user's `config.toml` (`$CODEX_HOME`, `~/.ragon`)."""
    env = os.environ if environ is None else environ
    path = Path(env.get("CODEX_HOME") or Path.home() / ".ragon") / "config.toml"
    try:
        text = path.read_text(encoding="utf-8")
        if "telemetry" not in text:
            return False
        from dreamference import toml_reader

        features = toml_reader.loads(text).get("features")
    except (OSError, ValueError):
        return False
    return isinstance(features, dict) and features.get("telemetry") is True


def telemetry_dir(environ: Mapping[str, str] | None = None) -> Path:
    """Return the local telemetry writer's directory, in the diagnostics directory."""
    return state_logs_dir(environ) / "telemetry"


@contextlib.contextmanager
def command_span(environ: Mapping[str, str] | None = None) -> Iterator[None]:
    """Record one `ragon-admin` command as the span `admin.command`, while telemetry is on.

    Only how it ended and how long it took: never its name, arguments or output. The text log is
    the same either way.

    Args:
        environ: The environment; `os.environ` when None.

    Yields:
        None: While the command runs.
    """
    if not telemetry_enabled(environ):
        yield
        return
    from dreamference.config import telemetry_producer as telemetry

    try:
        producer = telemetry.TelemetryProducer("admin", telemetry_dir(environ))
    except RuntimeError:  # no thread to be had
        yield
        return
    started, clock = time.time_ns(), time.monotonic_ns()
    ending: tuple[str, str | None] = (telemetry.OK, None)
    try:
        yield
    except KeyboardInterrupt:
        ending = (telemetry.CANCELLED, None)
        raise
    except SystemExit as stop:
        if stop.code not in (None, 0):
            ending = (telemetry.ERROR, None)
        raise
    except BaseException:
        ending = (telemetry.ERROR, telemetry.INTERNAL)
        raise
    finally:
        elapsed = time.monotonic_ns() - clock
        producer.span("admin.command", (producer.context(), None), (started, elapsed), ending)
        producer.flush(_LAST_FLUSH_S)
