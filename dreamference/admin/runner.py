"""The Admin mode runner: `ragon-admin admin-exec`, one catalogue action in, one result out.

It reads one request as JSON on standard input, checks it against the wheel's own copy of the
catalogue, builds the parser's own Namespace for the action (never an argument string, never a
shell), runs the matching `ragon-admin` function with its printed lines captured, and writes one
result envelope as JSON (specs/DREAMFERENCE_RAGON_ADMIN_UI.md section 4).

The wire shape, kept in one place so the page's translation table can take it over in one step:
`{"action": str, "inputs": {...}}` in; `{"ok", "summary", "fields", "log", "once"}` out, with
`"refused"` (the catalogue or the air-gap rule said no) or `"greyed"` (this platform or build
cannot do it yet, with `"reason"`) added when it did not run.
"""

from __future__ import annotations

import argparse
import contextlib
import contextvars
import json
import os
import re
import shlex
import shutil
import sqlite3
import sys
import tempfile
import time
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from typing import Any, ClassVar, Final, TextIO

from dreamference.admin import catalogue
from dreamference.admin.catalogue import AdminRefusalError

# English source of every sentence the page shows; the keys are what A3's table will take over.
TEXT: Final[dict[str, str]] = {
    "bad_request": "The request is not one JSON object with an action.",
    "too_large": "The request is too large.",
    "airgapped": "This node is air-gapped.",
    "planned": "Comes with the {spec} work; not in this build yet.",
    "not_wired": "This node's runner does not carry this action yet.",
    "platform": "This node runs {platform}; this action needs Linux for now.",
    "failed": "The action failed.",
    "exited": "The action ended with exit code {code}.",
    "done": "Done.",
    "secret_output": "This action prints a secret; it comes with the one-time result work.",
    "argv_secret": "`{field}` would reach the engine's argument list; it comes with a safer hand-over.",
    "no_list": "`{field}` has no list this node can check it against yet.",
    "not_choice": "`{field}` is not one of the choices.",
    "unplaceable": "`{field}` cannot be placed on this command.",
    "unknown_action": "This node does not know that action. Update it to use this page.",
}

SECRET_PLACEHOLDER: Final[str] = "<secret>"
DASHBOARD: Final[str] = "dashboard.summary"
METRICS_HISTORY: Final[str] = "metrics.history"
FLEET_TAG_SET: Final[str] = "fleet.tag.set"
FLEET_TAG_REMOVE: Final[str] = "fleet.tag.remove"
LINUX: Final[str] = "linux"
NO_ROOT: Final[str] = "none"
OP_SHOW: Final[str] = "show"
PLANNED: Final[str] = "planned"
AIRGAP_OFF: Final[str] = "off"
ON: Final[str] = "on"
OFF: Final[str] = "off"
LOW_DISK_SHARE: Final[float] = 0.1
LOW_MEMORY_SHARE: Final[float] = 0.08
KEEP_HISTORY_SECONDS: Final[int] = 30 * 86400
MINUTE_SECONDS: Final[int] = 60
CHART_BUCKETS: Final[int] = 24
HISTORY_BUCKETS: Final[int] = 120
MONITOR_DB_REL: Final[str] = ".local/share/dreamference/monitor/node/monitor.sqlite"
THERMAL_ZONE_PATH: Final[str] = "/sys/class/thermal/thermal_zone0/temp"
ADMIN_STATE_REL: Final[str] = ".local/share/dreamference/admin"
BACKUP_STATUS_FILE: Final[str] = "backup-status.json"
UPDATE_STATUS_FILE: Final[str] = "update-status.json"
TAGS_STATE_FILE: Final[str] = "admin-fleet-tags.json"
TABLE_SAMPLES: Final[str] = "samples"
TABLE_METRICS: Final[str] = "metrics"
STATE_OK: Final[str] = "ok"
STATE_DOWN: Final[str] = "down"
STATE_FAILED: Final[str] = "failed"
BAD_PROBE_STATES: Final[frozenset[str]] = frozenset({"degraded", "down"})
BACKUP_STATES: Final[frozenset[str]] = frozenset({"ok", "failed", "none"})
DAY_SECONDS: Final[int] = 86400
METRIC_COLUMNS: Final[dict[str, tuple[str, ...]]] = {
    "sessions": ("sessions",),
    "speed": ("tokens_per_sec",),
    "memory": ("mem_used_bytes", "mem_total_bytes"),
    "temperature": ("temp_c",),
    "disk": ("disk_used_bytes", "disk_total_bytes"),
    "watts": ("watts",),
}
MAX_REQUEST_BYTES: Final[int] = 1_048_576
MAX_LOG_LINES: Final[int] = 2000
MAX_LOG_LINE: Final[int] = 2000
_ANSI: Final[re.Pattern[str]] = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
_CAMEL: Final[re.Pattern[str]] = re.compile(r"(?<!^)([A-Z])")

# Catalogue field -> the parser attribute, where it is not the field's snake case.
DEST_OVERRIDES: Final[dict[tuple[str, str], str]] = {
    ("node.provision", "nodes"): "hosts",
    ("node.primary", "self"): "primary_self",
    ("node.migrate", "secondary"): "secondaries",
    ("matrix.add-user", "user"): "name",
    ("matrix.push", "on"): "state",
    ("night.pause", "for"): "duration",
    ("gmail.search", "n"): "max_results",
    ("gmail.read", "id"): "message_id",
}

# What a Windows or Mac node cannot do yet: whatever needs the root helper, and these areas.
LINUX_ONLY_PREFIXES: Final[tuple[str, ...]] = (
    "server.",
    "host.",
    "swe-bench.",
    "adapter.",
    "codex.",
    "forge.",
    "signal.",
    "diffusion-model.",
)
# The marker of an input chosen from a list: `pick:<list>` or `list:pick:<list>`.
PICK: Final[str] = "pick:"
# Actions whose output is a secret shown once: greyed until a result function of their own hands
# the secret over through `emit_once` (a printed line would reach `log` and `summary`).
SECRET_OUTPUT: Final[frozenset[str]] = frozenset(
    {
        "node.join-code",
        "node.user.invite",
        "node.user.key",
        "node.user.reset",
        "node.service-key.rotate",
        "remote.code",
        "chat.telegram.pair",
        "signal.pair-code",
        "chat.pair-code",
        "forge.password",
        "admin.key.mint",
        "matrix.add-user",
    }
)
# `noKey` actions whose output holds no secret.
NO_SECRET_OUTPUT: Final[frozenset[str]] = frozenset(
    {
        "host.root-helper.install",
        "host.root-helper.remove",
        "admin.key.list",
        "admin.key.revoke",
        "backup.destination",
    }
)
# Secret inputs the command would put into an argument list that is recorded (docker, ps).
ARGV_SECRETS: Final[frozenset[tuple[str, str]]] = frozenset({("server.start", "apiKey")})
PLATFORM_NAMES: Final[dict[str, str]] = {"linux": "Linux", "darwin": "macOS", "win32": "Windows"}

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]


class AdminRunner:
    """Checks and runs one Admin mode action on this node."""

    _once: ClassVar[contextvars.ContextVar[dict[str, Any] | None]] = contextvars.ContextVar(
        "admin_runner_once", default=None
    )

    # Actions with their own result function, added to the built-in ones; the rest go through
    # the parser's Namespace.
    HANDLERS: ClassVar[dict[str, Handler]] = {}

    @classmethod
    def handler(cls, action: str) -> Handler | None:
        """The result function of an action that has one of its own."""
        if action == DASHBOARD:
            return cls.dashboard_summary
        if action == METRICS_HISTORY:
            return cls.metrics_history
        if action == FLEET_TAG_SET:
            return cls.fleet_tag_set
        if action == FLEET_TAG_REMOVE:
            return cls.fleet_tag_remove
        return cls.HANDLERS.get(action)

    # ---- the result side -------------------------------------------------------------------

    @classmethod
    def emit_once(cls, key: str, value: object) -> None:
        """Hands a secret shown once (a reset password, a new key) to the result's `once`.

        Args:
            key: The name the page shows it under.
            value: The secret; it never reaches the log, a record or the audit.
        """
        bag = cls._once.get()
        if bag is not None:
            bag[key] = value

    @classmethod
    def _refused(cls, why: str, **extra: object) -> dict[str, Any]:
        return {"ok": False, "summary": why, "fields": {}, "log": [], "once": {}, **extra}

    @classmethod
    def _text(cls, key: str, **values: str) -> str:
        return TEXT[key].format(**values)

    # ---- routing: action -> the parser's own subcommand -----------------------------------

    @classmethod
    def _route(cls, action: str) -> list[tuple[argparse.ArgumentParser, str | None]] | None:
        """The parser chain for an action named like its command path, or None.

        Returns:
            `[(parser, name of the subcommand taken from it)]`, the last entry's name None.
        """
        from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

        current = DreamferenceCLIController.build_parser()
        chain: list[tuple[argparse.ArgumentParser, str | None]] = []
        for name in action.split("."):
            holder = next(
                (
                    item
                    for item in current._actions
                    if isinstance(item, argparse._SubParsersAction) and name in item.choices
                ),
                None,
            )
            if holder is None:
                return None
            chain.append((current, name))
            current = holder.choices[name]
        chain.append((current, None))
        return chain

    @classmethod
    def _dest(cls, action: str, field: str) -> str:
        return DEST_OVERRIDES.get((action, field), _CAMEL.sub(r"_\1", field).lower())

    @classmethod
    def _option(cls, parser: argparse.ArgumentParser, dest: str) -> argparse.Action | None:
        return next((item for item in parser._actions if item.dest == dest), None)

    @classmethod
    def wired(cls, action: str, inputs: Mapping[str, Any] | None = None) -> bool:
        """Whether the parser has a command for the action and an attribute for each given input.

        Args:
            action: The action's name.
            inputs: The inputs to place; the catalogue's own fields when absent.

        Returns:
            True when `build_namespace` can place every input.
        """
        chain = cls._route(action)
        if chain is None:
            return False
        fields = (
            inputs
            if inputs is not None
            else catalogue.load_catalogue()["actions"][action]["inputs"]
        )
        return all(
            cls._option(chain[-1][0], cls._dest(action, field)) is not None for field in fields
        )

    @classmethod
    def build_namespace(cls, action: str, inputs: Mapping[str, Any]) -> argparse.Namespace:
        """The Namespace the parser would have built for this command and these inputs.

        Defaults come from the parsers themselves, the inputs are laid over them, and no argument
        string is built or parsed.

        Args:
            action: The action's name; its parts are the command path.
            inputs: The checked inputs.

        Returns:
            The Namespace to hand to the command's function.

        Raises:
            AdminRefusalError: The action has no command here or an input has no attribute.
        """
        chain = cls._route(action)
        if chain is None:
            raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')}")
        namespace = argparse.Namespace()
        for parser, taken in chain:
            cls._defaults(namespace, parser, taken)
        last = chain[-1][0]
        cls._place(namespace, last, action, inputs)
        cls._fill_lists(namespace, chain)
        return namespace

    @classmethod
    def _place(
        cls,
        namespace: argparse.Namespace,
        parser: argparse.ArgumentParser,
        action: str,
        inputs: Mapping[str, Any],
    ) -> None:
        """Lays the inputs over the defaults and refuses a command's missing required argument."""
        given = set()
        for field, value in inputs.items():
            option = cls._option(parser, cls._dest(action, field))
            if option is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{field}`)")
            if value is False and option.nargs != 0 and OFF not in (option.choices or ()):
                continue  # an unset switch on an option that takes a value keeps its default
            setattr(namespace, option.dest, cls._coerce(option, value, action, field))
            given.add(option.dest)
        for item in parser._actions:
            needed = item.required if item.option_strings else item.nargs in (None, "+")
            if needed and item.dest not in given and not isinstance(item, argparse._HelpAction):
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{item.dest}`)")

    @classmethod
    def _fill_lists(
        cls,
        namespace: argparse.Namespace,
        chain: list[tuple[argparse.ArgumentParser, str | None]],
    ) -> None:
        """Positional `*` and `+` arguments that were not given read `[]`, as the parser has it."""
        for item in (item for parser, _taken in chain for item in parser._actions):
            if item.option_strings or item.nargs not in ("*", "+") or item.default is not None:
                continue
            if getattr(namespace, item.dest, None) is None:
                setattr(namespace, item.dest, [])

    @classmethod
    def _defaults(
        cls, namespace: argparse.Namespace, parser: argparse.ArgumentParser, taken: str | None
    ) -> None:
        """Sets a parser's defaults and the name of the subcommand taken, as parse_args would."""
        for item in parser._actions:
            if isinstance(item, argparse._SubParsersAction):
                if taken in item.choices and item.dest not in (argparse.SUPPRESS, None):
                    setattr(namespace, item.dest, taken)
            elif item.dest != argparse.SUPPRESS and item.default is not argparse.SUPPRESS:
                setattr(namespace, item.dest, item.default)
        for key, value in parser._defaults.items():
            setattr(namespace, key, value)

    @classmethod
    def _coerce(
        cls, option: argparse.Action, value: object, action: str = "", field: str = ""
    ) -> object:
        """Places a value the way argparse would have parsed its text.

        Applies `type`, wraps a scalar for `nargs` of `+`, `*` or a count, maps a bool onto an
        on/off choice, and enforces `choices`.

        Raises:
            AdminRefusalError: The value is outside the choices or cannot sit on this option.
        """
        takes_value = option.nargs != 0 and not isinstance(
            option, (argparse._StoreTrueAction, argparse._StoreFalseAction)
        )
        many = takes_value and (option.nargs in ("+", "*") or isinstance(option.nargs, int))
        if isinstance(value, bool) and takes_value:
            on_off = ON if value else OFF
            if on_off not in (option.choices or ()):
                raise AdminRefusalError(f"`{action}`: {cls._text('unplaceable', field=field)}")
            value = on_off
        text_option = takes_value and not many and not isinstance(option, argparse._AppendAction)
        if isinstance(value, list) and text_option:
            value = ",".join(str(item) for item in value)  # a comma-separated text option
        if many and not isinstance(value, list):
            value = [value]
        value = cls._typed(option, value)
        for item in value if isinstance(value, list) else [value]:
            if option.choices is not None and item not in option.choices:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_choice', field=field)}")
        return value

    @classmethod
    def _typed(cls, option: argparse.Action, value: object) -> object:
        convert = option.type
        if not callable(convert):
            return value
        if isinstance(value, list):
            return [convert(item) if isinstance(item, str) else item for item in value]
        return convert(value) if isinstance(value, str) else value

    # ---- show command ----------------------------------------------------------------------

    @classmethod
    def show_command(cls, action: str, inputs: Mapping[str, Any]) -> str:
        """The equal `ragon-admin` text for an action, secrets as placeholders.

        The page still runs the typed action, never this text.

        Args:
            action: The action's name.
            inputs: The inputs.

        Returns:
            The command line, which parses to the same Namespace as the typed action except that
            each secret reads `<secret>`.

        Raises:
            AdminRefusalError: The action has no command here.
        """
        chain = cls._route(action)
        if chain is None:
            raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')}")
        last = chain[-1][0]
        spec = catalogue.load_catalogue()["actions"][action]["inputs"]
        words = ["ragon-admin", *action.split(".")]
        positional: list[str] = []
        for field, value in inputs.items():
            option = cls._option(last, cls._dest(action, field))
            if option is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{field}`)")
            kind = spec.get(field)
            shown = SECRET_PLACEHOLDER if kind in ("secret", "secret?") else value
            tokens = cls._tokens(option, shown)
            (words if option.option_strings else positional).extend(tokens)
        return shlex.join([*words, *positional])

    @classmethod
    def _tokens(cls, option: argparse.Action, value: object) -> list[str]:
        if option.nargs == 0:
            return [option.option_strings[0]] if value else []
        if isinstance(value, bool) and option.choices and (ON in option.choices):
            value = ON if value else OFF
        if (
            isinstance(value, list)
            and option.nargs is None
            and not isinstance(option, argparse._AppendAction)
        ):
            value = ",".join(str(item) for item in value)
        values = [str(item) for item in value] if isinstance(value, list) else [str(value)]
        if not option.option_strings:
            return values
        if option.nargs in ("+", "*") or isinstance(option.nargs, int):
            return [option.option_strings[0], *values]
        return [token for item in values for token in (option.option_strings[0], item)]

    # ---- the checks around a run -----------------------------------------------------------

    @classmethod
    def platform_name(cls) -> str:
        """This node's platform as `linux`, `darwin` or `win32`."""
        return sys.platform if sys.platform in PLATFORM_NAMES else "linux"

    @classmethod
    def platform_answer(cls, action: str, platform: str | None = None) -> dict[str, Any] | None:
        """The greyed answer for an action this platform cannot do yet, never a missing one.

        Args:
            action: The action's name.
            platform: `linux`, `darwin` or `win32`; this node's when absent.

        Returns:
            None when the platform can do it, else the answer with its reason.
        """
        platform = platform or cls.platform_name()
        if platform == LINUX:
            return None
        entry = catalogue.load_catalogue()["actions"][action]
        if entry["root"] == NO_ROOT and not action.startswith(LINUX_ONLY_PREFIXES):
            return None
        reason = cls._text("platform", platform=PLATFORM_NAMES.get(platform, platform))
        return cls._refused(reason, greyed=True, reason=reason)

    @classmethod
    def airgap_level(cls) -> str:
        """This node's `/airgapped` level; the stricter of its files, `on` when unreadable."""
        from dreamference.node.node_job import NodeJob

        return NodeJob.node_airgap_level()

    # ---- running -------------------------------------------------------------------------------

    @classmethod
    def run(
        cls,
        request: Mapping[str, Any],
        *,
        platform: str | None = None,
        airgapped: bool | None = None,
        lists: Mapping[str, Any] | None = None,
    ) -> dict[str, Any]:
        """Checks and runs one request, and returns the result envelope.

        Args:
            request: `{"action", "inputs"}`, or `{"op": "show", ...}` for the show command only.
            platform: Override of this node's platform (tests, the member hop).
            airgapped: Override of the node's air-gap state.
            lists: The picker lists to check `pick:` values against.

        Returns:
            `{"ok", "summary", "fields", "log", "once"}`, plus `refused` or `greyed` when it did
            not run. Nothing in it ever holds a secret input.
        """
        action, inputs = request.get("action"), request.get("inputs", {})
        if not isinstance(action, str) or not isinstance(inputs, dict):
            return cls._refused(cls._text("bad_request"), refused="request")
        section = catalogue.load_catalogue()
        if action not in section["actions"]:
            return cls._refused(cls._text("unknown_action"), refused="unknown_action")
        try:
            catalogue.vet_action_inputs(action, inputs, dict(lists or {}), section)
        except AdminRefusalError as error:
            return cls._refused(str(error), refused="inputs")
        if request.get("op") == OP_SHOW:
            return cls._show(action, inputs)
        blocked = cls._blocked(action, inputs, section, platform, airgapped)
        blocked = blocked or cls._unsafe_inputs(action, inputs, dict(lists or {}), section)
        if blocked is not None:
            return blocked
        return cls._execute(action, inputs, section["actions"][action]["inputs"])

    @classmethod
    def _unsafe_inputs(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        lists: Mapping[str, Any],
        section: Mapping[str, Any],
    ) -> dict[str, Any] | None:
        """Refuses what the runner cannot run safely: argv secrets and unchecked picks."""
        for field, value in inputs.items():
            if (action, field) in ARGV_SECRETS and value:
                return cls._refused(cls._text("argv_secret", field=field), refused="inputs")
        spec = section["actions"][action]["inputs"]
        for field, value in inputs.items():
            kind = str(spec.get(field, ""))
            # `pick:<list>` and `list:pick:<list>` alike: a pick is refused without its list.
            if PICK not in kind or value in (None, "", []):
                continue
            if kind.split(PICK, 1)[1].rstrip("?") in lists:
                continue
            chain = cls._route(action)
            option = cls._option(chain[-1][0], cls._dest(action, field)) if chain else None
            if option is None or option.choices is None:
                return cls._refused(cls._text("no_list", field=field), refused="inputs")
        return None

    @classmethod
    def _blocked(
        cls,
        action: str,
        inputs: Mapping[str, Any],
        section: Mapping[str, Any],
        platform: str | None,
        airgapped: bool | None,
    ) -> dict[str, Any] | None:
        """The answer for an action that must not run here (planned, platform, air gap, not wired)."""
        entry = section["actions"][action]
        reason = None
        if PLANNED in entry:
            reason = cls._text("planned", spec=str(entry[PLANNED]))
        grey = cls.platform_answer(action, platform)
        if reason is None and grey is not None:
            return grey
        if reason is None and action in SECRET_OUTPUT and cls.handler(action) is None:
            reason = cls._text("secret_output")
        if reason is None:
            down = cls.airgap_level() != AIRGAP_OFF if airgapped is None else airgapped
            if catalogue.effective(action, inputs, section)["network"] and down:
                return cls._refused(cls._text("airgapped"), refused="airgapped")
            if cls.handler(action) is None and not cls.wired(action, inputs):
                reason = cls._text("not_wired")
        if reason is None:
            return None
        return cls._refused(reason, greyed=True, reason=reason)

    @classmethod
    def _show(cls, action: str, inputs: Mapping[str, Any]) -> dict[str, Any]:
        try:
            command = cls.show_command(action, inputs)
        except AdminRefusalError as error:
            reason = str(error)
            return cls._refused(reason, greyed=True, reason=reason)
        return {
            "ok": True,
            "summary": command,
            "fields": {"command": command},
            "log": [],
            "once": {},
        }

    @classmethod
    def _execute(
        cls, action: str, inputs: Mapping[str, Any], spec: Mapping[str, Any]
    ) -> dict[str, Any]:
        secrets = [
            str(value)
            for field, value in inputs.items()
            if spec.get(field) in ("secret", "secret?") and value
        ]
        namespace: argparse.Namespace | None = None
        if cls.handler(action) is None:
            try:
                namespace = cls.build_namespace(action, inputs)
            except AdminRefusalError as error:
                return cls._refused(str(error), refused="inputs")
        bag: dict[str, Any] = {}
        token = cls._once.set(bag)
        result: dict[str, Any] = {"fields": {}}
        ok, summary = True, ""
        with tempfile.TemporaryFile(mode="w+", encoding="utf-8", errors="replace") as sink:
            try:
                with cls._captured(sink):
                    result, summary = cls._invoke(action, inputs, namespace)
            except SystemExit as stop:
                if stop.code not in (0, None):
                    ok, summary = False, cls._text("exited", code=str(stop.code))
            except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
                ok, summary = False, cls._text("failed")
            finally:
                cls._once.reset(token)
            sink.flush()
            sink.seek(0)
            text = sink.read()
        if result.get("ok") is False:
            ok = False
        hidden = [*secrets, *[str(v) for v in bag.values()]]
        log = cls._clean(text, hidden)
        summary = summary or (log[-1][:200] if log and ok else cls._text("done") if ok else "")
        return {
            "ok": ok,
            "summary": cls._scrub(summary, hidden),
            "fields": result.get("fields", {}) if ok else {},
            "log": log,
            "once": bag if ok else {},
        }

    @classmethod
    def _invoke(
        cls, action: str, inputs: Mapping[str, Any], namespace: argparse.Namespace | None
    ) -> tuple[dict[str, Any], str]:
        handler = cls.handler(action)
        if handler is not None:
            result = handler(inputs)
            return result, str(result.get("summary", ""))
        assert namespace is not None
        cls._call_command(namespace)
        return {"fields": {}}, ""

    @classmethod
    @contextlib.contextmanager
    def _captured(cls, sink: TextIO) -> Iterator[None]:
        """Sends Python's stdout and stderr and file descriptors 1 and 2 (children) into `sink`."""
        for stream in (sys.stdout, sys.stderr):
            with contextlib.suppress(Exception):
                stream.flush()
        saved = [os.dup(1), os.dup(2)]
        try:
            os.dup2(sink.fileno(), 1)
            os.dup2(sink.fileno(), 2)
            with contextlib.redirect_stdout(sink), contextlib.redirect_stderr(sink):
                yield
        finally:
            with contextlib.suppress(Exception):
                sink.flush()
            os.dup2(saved[0], 1)
            os.dup2(saved[1], 2)
            for fd in saved:
                os.close(fd)

    @classmethod
    def _call_command(cls, namespace: argparse.Namespace) -> None:
        from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController

        DreamferenceCLIController.run_cli(args=namespace)

    @classmethod
    def _scrub(cls, text: str, secrets: list[str]) -> str:
        for secret in sorted({s for s in secrets if s}, key=len, reverse=True):
            text = text.replace(secret, SECRET_PLACEHOLDER)
        return text

    @classmethod
    def _clean(cls, text: str, secrets: list[str]) -> list[str]:
        text = cls._scrub(_ANSI.sub("", text), secrets)
        lines = [line.rstrip()[:MAX_LOG_LINE] for line in text.splitlines() if line.strip()]
        return lines[-MAX_LOG_LINES:]

    # ---- results that read this node ------------------------------------------------------

    @staticmethod
    def _duration_seconds(period: str) -> int:
        """Converts a validated catalogue duration (`30m`, `24h`, `7d`) into seconds."""
        text = period.strip()
        units = {"s": 1, "m": 60, "h": 3600, "d": 86400}
        factor = units.get(text[-1:], 1)
        digits = text[:-1] if text[-1:] in units else text
        try:
            seconds = int(digits) * factor
        except ValueError:
            return 86400
        return max(MINUTE_SECONDS, min(seconds, KEEP_HISTORY_SECONDS))

    @classmethod
    def _monitor_db_path(cls) -> Path:
        return Path.home() / MONITOR_DB_REL

    @classmethod
    def _query_series(
        cls,
        conn: sqlite3.Connection,
        period_secs: int,
        buckets: int,
        kinds: set[str] | None = None,
    ) -> list[dict[str, Any]]:
        now = int(time.time())
        start = now - period_secs
        span = max(MINUTE_SECONDS, period_secs // max(1, buckets))
        rows = conn.execute(
            "SELECT (ts / ?) * ? AS bucket, AVG(sessions), AVG(tokens_per_sec), "
            "AVG(mem_used_bytes), MAX(mem_total_bytes), AVG(temp_c), "
            "AVG(disk_used_bytes), MAX(disk_total_bytes), AVG(watts) "
            "FROM metrics WHERE ts >= ? AND ts <= ? GROUP BY ts / ? ORDER BY bucket",
            (span, span, start, now + 1, span),
        ).fetchall()
        keep: set[str] | None = None
        if kinds:
            keep = {col for kind in kinds for col in METRIC_COLUMNS.get(kind, ())}
        series: list[dict[str, Any]] = []
        names = (
            "sessions",
            "tokens_per_sec",
            "mem_used_bytes",
            "mem_total_bytes",
            "temp_c",
            "disk_used_bytes",
            "disk_total_bytes",
            "watts",
        )
        int_cols = {"mem_used_bytes", "mem_total_bytes", "disk_used_bytes", "disk_total_bytes"}
        for row in rows:
            point: dict[str, Any] = {"ts": int(row[0])}
            for idx, col in enumerate(names, start=1):
                if keep is not None and col not in keep:
                    continue
                val = row[idx]
                point[col] = (
                    None
                    if val is None
                    else (round(float(val)) if col in int_cols else round(float(val), 2))
                )
            series.append(point)
        return series

    @staticmethod
    def _parse_json_dict(raw: object) -> dict[str, Any]:
        if not isinstance(raw, str):
            return {}
        try:
            parsed = json.loads(raw)
        except ValueError:
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @classmethod
    def _read_samples_table(cls, conn: sqlite3.Connection) -> dict[str, Any]:
        rows = conn.execute(
            "SELECT item, state, detail, vals FROM samples WHERE ts = (SELECT MAX(ts) FROM samples)"
        ).fetchall()
        return {
            str(item): {
                "state": str(state),
                "detail": str(detail),
                "vals": cls._parse_json_dict(raw_vals),
            }
            for item, state, detail, raw_vals in rows
        }

    @staticmethod
    def _read_latest_metrics(conn: sqlite3.Connection) -> dict[str, Any] | None:
        row = conn.execute(
            "SELECT ts, sessions, tokens_per_sec, mem_used_bytes, mem_total_bytes, "
            "temp_c, disk_used_bytes, disk_total_bytes, watts "
            "FROM metrics ORDER BY ts DESC LIMIT 1"
        ).fetchone()
        if row is None:
            return None
        cols = (
            "ts",
            "sessions",
            "tokens_per_sec",
            "mem_used_bytes",
            "mem_total_bytes",
            "temp_c",
            "disk_used_bytes",
            "disk_total_bytes",
            "watts",
        )
        out = dict(zip(cols, row, strict=True))
        out["ts"] = int(row[0])
        return out

    @classmethod
    def _monitor_snapshot(cls) -> dict[str, Any]:
        """Reads the latest local node-monitor state and 24h chart points when present."""
        out: dict[str, Any] = {"items": {}, "latest": None, "history": []}
        db_path = cls._monitor_db_path()
        if not db_path.is_file():
            return out
        try:
            conn = sqlite3.connect(f"file:{db_path.as_posix()}?mode=ro", uri=True, timeout=1.0)
        except sqlite3.Error:
            return out
        with contextlib.closing(conn), contextlib.suppress(sqlite3.Error, OSError):
            tables = {
                str(r[0])
                for r in conn.execute(
                    "SELECT name FROM sqlite_master WHERE type='table'"
                ).fetchall()
            }
            if TABLE_SAMPLES in tables:
                out["items"] = cls._read_samples_table(conn)
            if TABLE_METRICS in tables:
                out["latest"] = cls._read_latest_metrics(conn)
                out["history"] = cls._query_series(conn, DAY_SECONDS, CHART_BUCKETS)
        return out

    @staticmethod
    def _read_state_json(filename: str) -> dict[str, Any]:
        path = Path.home() / ADMIN_STATE_REL / filename
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return data if isinstance(data, dict) else {}

    @classmethod
    def _read_fleet_tags(cls) -> dict[str, list[str]]:
        with contextlib.suppress(ImportError):
            from dreamference.admin.fleet import Fleet

            return Fleet.tags()
        raw = cls._read_state_json(TAGS_STATE_FILE)
        return {
            str(node): sorted({tag for tag in tags if isinstance(tag, str)})
            for node, tags in raw.items()
            if isinstance(tags, list)
        }

    @staticmethod
    def _read_temperature_fallback() -> float | None:
        path = Path(THERMAL_ZONE_PATH)
        if not path.is_file():
            return None
        with contextlib.suppress(OSError, ValueError):
            return round(float(path.read_text(encoding="utf-8").strip()) / 1000.0, 1)
        return None

    @classmethod
    def _read_backup_summary(cls) -> dict[str, Any]:
        recorded = cls._read_state_json(BACKUP_STATUS_FILE)
        state = str(recorded.get("state", ""))
        if state in BACKUP_STATES:
            when = recorded.get("when")
            return {
                "state": state,
                "when": str(when) if isinstance(when, str) else None,
                "detail": str(recorded.get("detail", "")),
            }
        backups_dir = Path.home() / ".local/share/dreamference/backups"
        files: list[Path] = []
        with contextlib.suppress(OSError):
            if backups_dir.is_dir():
                files = [entry for entry in backups_dir.iterdir() if entry.is_file()]
        if files:
            with contextlib.suppress(OSError):
                newest = max(files, key=lambda entry: entry.stat().st_mtime)
                stamp = time.strftime("%Y-%m-%d", time.gmtime(newest.stat().st_mtime))
                return {"state": STATE_OK, "when": stamp, "detail": ""}
        return {"state": "none", "when": None, "detail": ""}

    @staticmethod
    def _read_bridges() -> dict[str, bool]:
        home = Path.home()
        return {
            "signal": (home / ".local/share/dreamference/signal/enabled").is_file()
            or (home / ".ragon/signal.toml").is_file(),
            "telegram": (home / ".ragon/chat.toml").is_file(),
            "matrix": (home / ".config/dreamference/matrix.json").is_file(),
        }

    @classmethod
    def _dashboard_memory(cls, latest: dict[str, Any] | None) -> dict[str, float]:
        from dreamference.hardware.hardware_manager import HardwareManager

        mem = HardwareManager.get_system_memory()
        if mem.total_gb <= 0 and latest is not None and latest.get("mem_total_bytes"):
            total_gb = round(float(latest["mem_total_bytes"]) / 1e9, 2)
            used_gb = round(float(latest.get("mem_used_bytes") or 0) / 1e9, 2)
            return {
                "usedGb": used_gb,
                "totalGb": total_gb,
                "availableGb": round(max(0.0, total_gb - used_gb), 2),
            }
        return {"usedGb": mem.used_gb, "totalGb": mem.total_gb, "availableGb": mem.available_gb}

    @classmethod
    def _dashboard_gpu(cls, items: dict[str, Any], sessions: int) -> dict[str, Any]:
        from dreamference.hardware.hardware_manager import HardwareManager

        gpu_vals = items.get("gpu", {}).get("vals", {})
        gpu_name = gpu_vals.get("name")
        if not isinstance(gpu_name, str) or not gpu_name:
            gpu_name = "NVIDIA GB10" if HardwareManager.gb10_on_pci() else None
        return {"name": gpu_name, "inUse": bool(gpu_vals.get("in_use")) or sessions > 0}

    @classmethod
    def _dashboard_problems(
        cls,
        *,
        up: bool,
        items: dict[str, Any],
        disk: tuple[bool, int],
        memory: dict[str, float],
        last_backup: dict[str, Any],
        last_update: dict[str, Any],
    ) -> list[dict[str, Any]]:
        problems: list[dict[str, Any]] = []
        disk_low, free_gb = disk
        if not up:
            detail = str(items.get("liveness", {}).get("detail", ""))
            problems.append({"kind": "node-down", "detail": detail})
        if disk_low:
            problems.append({"kind": "low-disk", "freeGb": free_gb})
        else:
            disk_bad = next(
                (
                    entry
                    for name, entry in items.items()
                    if name.startswith("disk:") and entry.get("state") in BAD_PROBE_STATES
                ),
                None,
            )
            if disk_bad is not None:
                problems.append({"kind": "disk-full", "detail": str(disk_bad.get("detail", ""))})
        psi_bad = next(
            (
                items[name]
                for name in ("psi", "mem_available")
                if items.get(name, {}).get("state") in BAD_PROBE_STATES
            ),
            None,
        )
        if psi_bad is not None:
            problems.append({"kind": "memory-pressure", "detail": str(psi_bad.get("detail", ""))})
        elif memory["totalGb"] > 0 and memory["availableGb"] / memory["totalGb"] < LOW_MEMORY_SHARE:
            problems.append({"kind": "memory-pressure", "availableGb": memory["availableGb"]})
        if last_backup["state"] == STATE_FAILED:
            problems.append({"kind": "backup-failed", "detail": last_backup["detail"]})
        if last_update.get("state") == STATE_FAILED or last_update.get("ok") is False:
            problems.append({"kind": "update-failed", "detail": str(last_update.get("detail", ""))})
        return problems

    @classmethod
    def dashboard_summary(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`dashboard.summary`: the node's own card, tags, sparkline and problems (section 2.2).

        Args:
            inputs: None are taken.

        Returns:
            `{"summary", "fields"}` with RQ-11.1 node card fields, tags, 24h chart points and
            active problems.
        """
        del inputs
        from dreamference import __version__
        from dreamference.node.node_identity import NodeIdentity

        node_id = NodeIdentity.read()
        usage = shutil.disk_usage("/")
        free_gb = round(usage.free / 1e9)
        level = cls.airgap_level()
        snap = cls._monitor_snapshot()
        items: dict[str, Any] = snap["items"]
        latest: dict[str, Any] | None = snap["latest"]

        up = items.get("liveness", {}).get("state") != STATE_DOWN
        server_item = items.get("server", {})
        server_vals = server_item.get("vals", {})
        raw_model = server_vals.get("model")
        model = str(raw_model) if isinstance(raw_model, str) and raw_model else None
        raw_sessions = latest.get("sessions") if latest is not None else server_vals.get("sessions")
        sessions = (
            max(0, round(float(raw_sessions))) if isinstance(raw_sessions, int | float) else 0
        )
        memory = cls._dashboard_memory(latest)
        raw_temp = latest.get("temp_c") if latest is not None else None
        temperature_c = (
            round(float(raw_temp), 1)
            if isinstance(raw_temp, int | float)
            else cls._read_temperature_fallback()
        )
        raw_watts = latest.get("watts") if latest is not None else None
        watts = round(float(raw_watts), 1) if isinstance(raw_watts, int | float) else None
        last_backup = cls._read_backup_summary()
        fleet_tags = cls._read_fleet_tags()
        disk_low = usage.total > 0 and usage.free / usage.total < LOW_DISK_SHARE
        problems = cls._dashboard_problems(
            up=up,
            items=items,
            disk=(disk_low, free_gb),
            memory=memory,
            last_backup=last_backup,
            last_update=cls._read_state_json(UPDATE_STATUS_FILE),
        )
        fields = {
            "nodeId": node_id,
            "up": up,
            "version": __version__,
            "platform": cls.platform_name(),
            "airgapped": level != AIRGAP_OFF,
            "airgapLevel": level,
            "model": model,
            "serverUp": server_item.get("state") == STATE_OK,
            "sessions": sessions,
            "memory": memory,
            "gpu": cls._dashboard_gpu(items, sessions),
            "temperatureC": temperature_c,
            "watts": watts,
            "disk": {"freeGb": free_gb, "totalGb": round(usage.total / 1e9)},
            "lastBackup": last_backup,
            "bridges": cls._read_bridges(),
            "tags": fleet_tags.get(node_id, []) if node_id else [],
            "fleetTags": fleet_tags,
            "history": snap["history"],
            "problems": problems,
        }
        return {"summary": f"{len(problems)} problem(s)", "fields": fields}

    @classmethod
    def metrics_history(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`metrics.history`: bucketed samples for a node and period (RQ-39.1, RQ-39.2).

        Args:
            inputs: Validated `node`, `period` and optional `kinds`.

        Returns:
            `{"summary", "fields"}` carrying `node`, `period` and `series`.
        """
        node = str(inputs.get("node", ""))
        period = str(inputs.get("period", "24h"))
        raw_kinds = inputs.get("kinds")
        kinds = (
            {str(item) for item in raw_kinds if isinstance(item, str)}
            if isinstance(raw_kinds, list)
            else None
        )
        period_secs = cls._duration_seconds(period)
        series: list[dict[str, Any]] = []
        db_path = cls._monitor_db_path()
        if db_path.is_file():
            with contextlib.suppress(sqlite3.Error, OSError):
                uri = f"file:{db_path.as_posix()}?mode=ro"
                with sqlite3.connect(uri, uri=True, timeout=1.0) as conn:
                    series = cls._query_series(conn, period_secs, HISTORY_BUCKETS, kinds)
        return {
            "summary": f"{len(series)} sample(s)",
            "fields": {"node": node, "period": period, "series": series},
        }

    @classmethod
    def fleet_tag_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.tag.set`: attaches a tag to a node on the primary (RQ-38.2)."""
        from dreamference.admin.fleet import Fleet

        node = str(inputs["node"])
        tag = str(inputs["tag"])
        answer = Fleet.tag_set(node, tag)
        return {
            "ok": bool(answer["ok"]),
            "summary": str(answer["summary"]),
            "fields": {"node": node, "tags": list(answer["tags"])},
        }

    @classmethod
    def fleet_tag_remove(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`fleet.tag.remove`: removes a tag from a node on the primary (RQ-38.2)."""
        from dreamference.admin.fleet import Fleet

        node = str(inputs["node"])
        tag = str(inputs["tag"])
        answer = Fleet.tag_remove(node, tag)
        return {
            "ok": bool(answer["ok"]),
            "summary": str(answer["summary"]),
            "fields": {"node": node, "tags": list(answer["tags"])},
        }

    # ---- the command ---------------------------------------------------------------------------

    @classmethod
    def main(cls, stdin: TextIO | None = None, stdout: TextIO | None = None) -> int:
        """`ragon-admin admin-exec`: one request on standard input, one result on standard output.

        Args:
            stdin: The input stream; `sys.stdin` when absent.
            stdout: The output stream; `sys.stdout` when absent.

        Returns:
            0 whenever an answer was written (a refusal is an answer), 1 when none could be.
        """
        source, sink = stdin or sys.stdin, stdout or sys.stdout
        raw = source.read(MAX_REQUEST_BYTES + 1)
        if len(raw) > MAX_REQUEST_BYTES:
            answer = cls._refused(cls._text("too_large"), refused="request")
        else:
            try:
                request = json.loads(raw)
            except ValueError:
                request = None
            answer = (
                cls.run(request)
                if isinstance(request, dict)
                else cls._refused(cls._text("bad_request"), refused="request")
            )
        sink.write(json.dumps(answer, ensure_ascii=False) + "\n")
        sink.flush()
        return 0
