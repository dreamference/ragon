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
import subprocess
import sys
import tempfile
from collections.abc import Callable, Iterator, Mapping
from typing import Any, ClassVar, Final, TextIO

from dreamference.admin import catalogue
from dreamference.admin.catalogue import AdminRefusalError
from dreamference.admin.jobs import AdminJobs
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.labs_registry import SWITCHES, LabsRegistry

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
_LINE_BREAK: Final[re.Pattern[str]] = re.compile(r"[\r\n]")
DASHBOARD: Final[str] = "dashboard.summary"
ENERGY: Final[str] = "energy.show"
QUIET_HOURS: Final[str] = "quiet-hours.set"
_ENERGY_DAYS: Final[dict[str, str]] = {"24h": "1", "7d": "7", "30d": "30"}
LINUX: Final[str] = "linux"
NO_ROOT: Final[str] = "none"
OP_SHOW: Final[str] = "show"
PLANNED: Final[str] = "planned"
AIRGAP_OFF: Final[str] = "off"
ON: Final[str] = "on"
OFF: Final[str] = "off"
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
        "second-step.enrol",
        "second-step.confirm",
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
        "second-step.remove",
        "node.user.second-step.reset",
    }
)
# Secret inputs the command would put into an argument list that is recorded (docker, ps).
ARGV_SECRETS: Final[frozenset[tuple[str, str]]] = frozenset({("server.start", "apiKey")})
LABS_LIST: Final[str] = "labs.list"
LABS_SET: Final[str] = "labs.set"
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
        if action == ENERGY:
            return cls.energy_show
        if action == QUIET_HOURS:
            return cls.quiet_hours_set
        return cls.HANDLERS.get(action) or {LABS_LIST: cls.labs_list, LABS_SET: cls.labs_set}.get(
            action
        )

    @classmethod
    def labs_list(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`labs.list`: each experimental switch, its state, what it does and how to go back."""
        return {"fields": LabsRegistry.list_switches(ConfigPathResolver.user_path())}

    @classmethod
    def labs_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`labs.set`: persists one switch under `[labs]`; a refused value writes nothing and fails."""
        summary = LabsRegistry.set_switch(
            str(inputs.get("switch", "")), inputs.get("on"), ConfigPathResolver.user_path()
        )
        return {"fields": {}, "summary": summary}

    @classmethod
    def node_step(cls, action: str) -> Handler | None:
        """The function of a node step the primary carries here through the hop, or None.

        Node steps (`move-primary.*`, row A30) are no catalogue actions: the page cannot ask for
        one, only an envelope signed by this node's primary reaches them (`NodeAdminHop`), and
        each checks its own inputs. Their answers can hold the accounts database, so they run
        with no captured log, no record and no audit line.

        Args:
            action: The requested action's name.

        Returns:
            Handler | None: `function(inputs)`, None for any other action.
        """
        from dreamference.node.move_primary import NODE_STEPS, MovePrimary

        if action not in NODE_STEPS:
            return None
        # This process answers the step, so it registers the bridges and the relay it can run.
        MovePrimary.wire_here()
        return lambda inputs: MovePrimary.node_step(action, inputs)

    @classmethod
    def _unlisted(cls, action: str, inputs: Mapping[str, Any], op: object) -> dict[str, Any]:
        """The answer for an action the catalogue does not list: a node step runs, the rest is refused."""
        step = cls.node_step(action)
        if step is None:
            return cls._refused(cls._text("unknown_action"), refused="unknown_action")
        if op == OP_SHOW:
            return cls._refused(cls._text("bad_request"), refused="request")
        return cls._step(step, inputs)

    @classmethod
    def _step(cls, step: Handler, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Runs a node step; an exception (a full disk, a permission) is an answer with `ok` false."""
        try:
            answer = step(inputs)
        except Exception:  # noqa: BLE001 - a failure is an answer, and names no message
            return {"ok": False, "summary": cls._text("failed")}
        if not isinstance(answer, dict) or not isinstance(answer.get("ok"), bool):
            return {"ok": False, "summary": cls._text("failed")}
        return answer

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
        if lists is None and action in (ENERGY, QUIET_HOURS):
            from dreamference.node.node_identity import NodeIdentity

            node_id = NodeIdentity.read()
            lists = {"node.list": [node_id] if node_id else []}
        section = catalogue.load_catalogue()
        if action not in section["actions"]:
            return cls._unlisted(action, inputs, request.get("op"))
        picker_lists = dict(lists or {})
        if action == LABS_SET:
            picker_lists.setdefault(LABS_LIST, [switch.name for switch in SWITCHES])
        try:
            catalogue.vet_action_inputs(action, inputs, picker_lists, section)
        except AdminRefusalError as error:
            return cls._refused(str(error), refused="inputs")
        if request.get("op") == OP_SHOW:
            return cls._show(action, inputs)
        blocked = cls._blocked(action, inputs, section, platform, airgapped)
        blocked = blocked or cls._unsafe_inputs(action, inputs, picker_lists, section)
        if blocked is not None:
            return blocked
        return cls._execute(action, inputs, section["actions"][action]["inputs"])

    @classmethod
    def run_job(cls, job_id: str, function: Callable[..., Mapping[str, Any]]) -> int:
        """Runs a queued action inside the job store's stdout and stderr capture.

        Args:
            job_id: The queued job's id.
            function: The selected action, called with restored inputs and the progress and log hooks.

        Returns:
            The job's exit status.
        """

        def invoke(
            inputs: Mapping[str, Any],
            *,
            progress: Callable[[int | None, str], None],
            log: Callable[[str], None],
        ) -> Mapping[str, Any]:
            record = AdminJobs.read(job_id)
            if record is None:
                raise RuntimeError("The running job record is unreadable.")
            hidden = {
                name: inputs[name]
                for name, shown in record["inputs"].items()
                if shown == SECRET_PLACEHOLDER and name in inputs
            }

            def report(percent: int | None, stage: str = "") -> None:
                # The job store flattens whitespace in the stage before writing it.
                progress(percent, AdminJobs.scrub(stage, hidden))

            if not any(_LINE_BREAK.search(str(value)) for value in hidden.values()):
                return function(inputs, progress=report, log=log)

            # The unit's live reader scrubs one line at a time. Capture multiline secrets
            # whole before sending any of that output to the job log.
            with tempfile.TemporaryFile(
                mode="w+", encoding="utf-8", errors="replace", newline=""
            ) as sink:
                try:
                    with cls._captured(sink):
                        return dict(
                            function(
                                inputs,
                                progress=report,
                                log=lambda line: log(AdminJobs.scrub(line, hidden)),
                            )
                        )
                finally:
                    sink.seek(0)
                    log(AdminJobs.scrub(sink.read(), hidden))

        return AdminJobs.execute(job_id, invoke)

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

    @classmethod
    def energy_show(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Returns the node monitor's energy data and the current background quiet hours."""
        from dreamference.cli.monitor_command import MonitorCommand
        from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours

        span = BackgroundQuietHours.read()
        quiet_hours = {"from": f"{span[0]:%H:%M}", "to": f"{span[1]:%H:%M}"} if span else None
        days = _ENERGY_DAYS.get(inputs["period"])
        if days is None:
            raise ValueError("The requested energy period is unavailable")
        binary = MonitorCommand.executable()
        if binary is not None:
            try:
                result = subprocess.run(
                    [binary, "metrics", "--days", days],
                    capture_output=True,
                    text=True,
                    check=True,
                    timeout=10,
                )
                report = json.loads(result.stdout)
                if isinstance(report["series"], list) and isinstance(
                    report["energy_per_day"], list
                ):
                    return {
                        "summary": "Energy readings",
                        "fields": {
                            "series": report["series"],
                            "energy_per_day": report["energy_per_day"],
                            "current": report.get("current"),
                            "quiet_hours": quiet_hours,
                        },
                    }
            except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError):
                pass
        return {
            "summary": "Energy readings unavailable",
            "fields": {"quiet_hours": quiet_hours, "telemetry_unavailable": True},
        }

    @classmethod
    def quiet_hours_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """Changes the node's background quiet hours and explains how to undo it."""
        from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours

        start, end = inputs["from"], inputs["to"]
        previous = BackgroundQuietHours.set(start, end)
        summary = (
            "Background quiet hours are off."
            if start == end
            else f"Background quiet hours set to {start}-{end} UTC."
        )
        if previous is not None:
            summary += f" To undo, set {previous[0]:%H:%M}-{previous[1]:%H:%M} UTC."
        elif start != end:
            summary += " To undo, use Clear quiet hours."
        return {"summary": summary}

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
        from dreamference.node.move_primary import MAX_STEP_BYTES, MovePrimary

        source, sink = stdin or sys.stdin, stdout or sys.stdout
        # Only a node step may pass the usual cap (the accounts database of a move-primary); the
        # cap counts bytes, and a request past 1 MiB must show a node step's shape before it is
        # parsed (the hop's own gate, `MovePrimary.large_request_ok`).
        raw, size = MovePrimary.read_request(source, MAX_STEP_BYTES)
        large = size > MAX_REQUEST_BYTES
        request: object = None
        if raw is not None and (not large or MovePrimary.large_request_ok(raw, size)):
            try:
                request = json.loads(raw)
            except (ValueError, RecursionError):
                request = None
        step = isinstance(request, dict) and cls.node_step(str(request.get("action"))) is not None
        if size > MAX_STEP_BYTES or (large and not step):
            answer = cls._refused(cls._text("too_large"), refused="request")
        elif isinstance(request, dict):
            answer = cls.run(request)
        else:
            answer = cls._refused(cls._text("bad_request"), refused="request")
        sink.write(json.dumps(answer, ensure_ascii=False) + "\n")
        sink.flush()
        return 0
