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
import io
import json
import re
import shlex
import shutil
import sys
from collections.abc import Callable, Mapping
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
    "unknown_action": "This node does not know that action. Update it to use this page.",
}

SECRET_PLACEHOLDER: Final[str] = "<secret>"
DASHBOARD: Final[str] = "dashboard.summary"
LINUX: Final[str] = "linux"
NO_ROOT: Final[str] = "none"
OP_SHOW: Final[str] = "show"
PLANNED: Final[str] = "planned"
AIRGAP_OFF: Final[str] = "off"
LOW_DISK_SHARE: Final[float] = 0.1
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
        for field, value in inputs.items():
            option = cls._option(last, cls._dest(action, field))
            if option is None:
                raise AdminRefusalError(f"`{action}`: {cls._text('not_wired')} (`{field}`)")
            setattr(namespace, option.dest, cls._coerce(option, value))
        return namespace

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
    def _coerce(cls, option: argparse.Action, value: object) -> object:
        """Applies the parser's own `type` to a value the way argparse would to its text."""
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
        if blocked is not None:
            return blocked
        return cls._execute(action, inputs, section["actions"][action]["inputs"])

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
        bag: dict[str, Any] = {}
        token = cls._once.set(bag)
        captured = io.StringIO()
        result: dict[str, Any] = {"fields": {}}
        ok, summary = True, ""
        try:
            with contextlib.redirect_stdout(captured), contextlib.redirect_stderr(captured):
                handler = cls.handler(action)
                if handler is not None:
                    result = handler(inputs)
                    summary = str(result.get("summary", ""))
                else:
                    cls._call_command(cls.build_namespace(action, inputs))
        except SystemExit as stop:
            if stop.code not in (0, None):
                ok, summary = False, cls._text("exited", code=str(stop.code))
        except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
            ok, summary = False, cls._text("failed")
        finally:
            cls._once.reset(token)
        log = cls._clean(captured.getvalue(), [*secrets, *[str(v) for v in bag.values()]])
        summary = summary or (log[-1][:200] if log and ok else cls._text("done") if ok else "")
        return {
            "ok": ok,
            "summary": cls._scrub(summary, [*secrets, *[str(v) for v in bag.values()]]),
            "fields": result.get("fields", {}) if ok else {},
            "log": log,
            "once": bag if ok else {},
        }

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
        lines = [_ANSI.sub("", line).rstrip() for line in text.splitlines()]
        lines = [cls._scrub(line, secrets)[:MAX_LOG_LINE] for line in lines if line.strip()]
        return lines[-MAX_LOG_LINES:]

    # ---- results that read this node ------------------------------------------------------

    @classmethod
    def dashboard_summary(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`dashboard.summary`: the node's own tiles, read only and cheap (section 2.2).

        Args:
            inputs: None are taken.

        Returns:
            `{"summary", "fields"}` with the node id, version, platform, air-gap level, disk and
            the problems to put on top.
        """
        from dreamference import __version__
        from dreamference.node.node_identity import NodeIdentity

        usage = shutil.disk_usage("/")
        free_gb = round(usage.free / 1e9)
        level = cls.airgap_level()
        problems = []
        if usage.free / usage.total < LOW_DISK_SHARE:
            problems.append({"kind": "low-disk", "freeGb": free_gb})
        fields = {
            "nodeId": NodeIdentity.read(),
            "version": __version__,
            "platform": cls.platform_name(),
            "airgapped": level != AIRGAP_OFF,
            "airgapLevel": level,
            "disk": {"freeGb": free_gb, "totalGb": round(usage.total / 1e9)},
            "problems": problems,
        }
        return {"summary": f"{len(problems)} problem(s)", "fields": fields}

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
