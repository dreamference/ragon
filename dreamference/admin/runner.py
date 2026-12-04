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
import hashlib
import json
import os
import re
import shlex
import shutil
import sys
import tempfile
from collections.abc import Callable, Iterator, Mapping
from pathlib import Path
from threading import Event, Thread
from typing import TYPE_CHECKING, Any, ClassVar, Final, TextIO

from dreamference.admin import catalogue
from dreamference.admin.catalogue import AdminRefusalError

if TYPE_CHECKING:
    from dreamference.config import DreamferenceConfig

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
    "model_unknown": "`{model}` is not a model Ragon offers.",
    "model_diffusion": "`{model}` is a diffusion model and cannot be served as the main model.",
    "model_set": "Main model set to {model} (was {previous}); restart the server to use it.",
    "memory_available": "{model} requires {required} GB free memory; {available} GB is available.",
    "memory_reserve": "{model} leaves less than {reserve} GB for the host on {total} GB memory.",
    "host_unsafe": "Host safety checks failed; run `ragon-admin host setup` before switching models.",
    "not_a_node": "Adapters are managed on a node, not on a client machine.",
    "adapter_choice": "Name a catalogued adapter or give a repository, not both.",
    "adapter_third_party_repo": "A third-party adapter requires a repository reference.",
    "adapter_installed": "Installed adapter {name} {version}.",
    "adapter_missing": "No adapter named {name} is installed.",
    "adapter_removed": "Removed adapter {name}.",
    "adapter_verified": "Verified {count} adapter(s).",
    "adapter_mismatch": "{failed} adapter check(s) failed.",
}

SECRET_PLACEHOLDER: Final[str] = "<secret>"
DASHBOARD: Final[str] = "dashboard.summary"
MODEL_LIST: Final[str] = "model.list"
MAIN_MODEL_SET: Final[str] = "main-model.set"
ADAPTER_LIST: Final[str] = "adapter.list"
ADAPTER_INSTALL: Final[str] = "adapter.install"
ADAPTER_REMOVE: Final[str] = "adapter.remove"
ADAPTER_VERIFY: Final[str] = "adapter.verify"
MODEL_DOWNLOAD: Final[str] = "model.download"
MODEL_INSPECT: Final[str] = "main-model.inspect"
MODEL_SYNC: Final[str] = "node.sync-model"
MODEL_CACHE_CLEAR: Final[str] = "clear.model-cache"
TENSORIZE_CACHE_CLEAR: Final[str] = "clear.tensorize-cache"
MODELS_JOBS: Final = frozenset(
    {
        MODEL_DOWNLOAD,
        MODEL_INSPECT,
        MODEL_SYNC,
        MODEL_CACHE_CLEAR,
        TENSORIZE_CACHE_CLEAR,
        ADAPTER_INSTALL,
        ADAPTER_VERIFY,
    }
)
GIT_BLOB_HASH_LENGTH: Final[int] = 40
_CACHE_CHECKSUM: Final = re.compile(r"[a-f0-9]{40}|[a-f0-9]{64}")
BYTES_STEP: Final[int] = 1000
HOST_RESERVE_GB: Final[float] = 12.0
REFUSED_KEY: Final[str] = "refused"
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
    ("diffusion-model.set", "name"): "model_name",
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

    _progress: ClassVar[contextvars.ContextVar[Callable[..., None] | None]] = (
        contextvars.ContextVar("admin_runner_progress", default=None)
    )

    # Actions with their own result function, added to the built-in ones; the rest go through
    # the parser's Namespace.
    HANDLERS: ClassVar[dict[str, Handler]] = {}

    @classmethod
    def handler(cls, action: str) -> Handler | None:
        """The result function of an action that has one of its own."""
        builtin: dict[str, Handler] = {
            DASHBOARD: cls.dashboard_summary,
            MODEL_LIST: cls.model_list,
            MODEL_DOWNLOAD: cls.model_download,
            MODEL_INSPECT: cls.main_model_inspect,
            MODEL_SYNC: cls.model_sync,
            MODEL_CACHE_CLEAR: cls.model_cache_clear,
            TENSORIZE_CACHE_CLEAR: cls.tensorize_cache_clear,
            MAIN_MODEL_SET: cls.main_model_set,
            ADAPTER_LIST: cls.adapter_list,
            ADAPTER_INSTALL: cls.adapter_install,
            ADAPTER_REMOVE: cls.adapter_remove,
            ADAPTER_VERIFY: cls.adapter_verify,
        }
        return builtin.get(action) or cls.HANDLERS.get(action)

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
        if action == ADAPTER_INSTALL:
            inputs = dict(inputs)
            commit = inputs.pop("commit", None)
            inputs.pop("confirmation", None)  # The CLI prompts for the manifest name.
            if inputs.get("repo"):
                inputs["repo"] = f"{inputs['repo']}@{commit or '<commit>'}"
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
    def run_job(cls, job_id: str) -> int:
        """Executes a queued Models action inside its Admin job unit."""
        from dreamference.admin.jobs import AdminJobs
        from dreamference.hardware.adapter_catalog import AdapterCatalog
        from dreamference.hardware.adapter_store import AdapterStore
        from dreamference.hardware.model_matrix_registry import ModelMatrixRegistry
        from dreamference.node.node_pairing import NodePairing

        record = AdminJobs.read(job_id)
        if not record:
            return 1
        action = record["action"]

        def execute(inputs: dict[str, Any], progress: Callable[..., None], log: Callable) -> dict:
            lists: dict[str, Any] = {}
            if action not in MODELS_JOBS:
                return cls._refused(cls._text("not_wired"), greyed=True)
            if action == MODEL_SYNC:
                lists = {
                    "model.list": [
                        key
                        for key in ModelMatrixRegistry.MATRIX
                        if ModelMatrixRegistry.is_offered(key)
                    ],
                    "node.list": [node["name"] for node in NodePairing.paired()],
                }
            elif action == ADAPTER_INSTALL and inputs.get("name"):
                lists["adapter.available"] = [row["name"] for row in AdapterCatalog.available()]
            elif action == ADAPTER_VERIFY:
                lists["adapter.list"] = list(AdapterStore.entries())
            token = cls._progress.set(progress)
            try:
                result = cls.run({"action": action, "inputs": inputs}, lists=lists)
                for line in result.pop("log", []):
                    log(line)
                return result
            finally:
                cls._progress.reset(token)

        return AdminJobs.execute(job_id, execute)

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
        if isinstance(result.get("ok"), bool):
            ok = bool(result["ok"])
        summary = summary or (log[-1][:200] if log and ok else cls._text("done") if ok else "")
        envelope: dict[str, Any] = {
            "ok": ok,
            "summary": cls._scrub(summary, hidden),
            "fields": result.get("fields", {}) if ok or REFUSED_KEY in result else {},
            "log": log,
            "once": bag if ok else {},
        }
        if not ok and isinstance(result.get(REFUSED_KEY), str):
            envelope[REFUSED_KEY] = result[REFUSED_KEY]
        return envelope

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

    # ---- models and adapters (section 7.2, 7.14) ------------------------------------------

    @classmethod
    def served_model_key(cls, host: str, configured: str) -> str | None:
        """The registry key of the model the local server is serving, or None when unreachable."""
        from dreamference.hardware import AdapterVerifier, model_key_for_served_id

        served = AdapterVerifier.served_id(host)
        return model_key_for_served_id(served, configured) if served else None

    @classmethod
    def _dir_bytes(cls, folder: os.PathLike[str]) -> int:
        root = Path(folder)
        if not root.exists():
            return 0
        size = 0
        for item in root.rglob("*"):
            # A concurrent download can move a partial to its final blob name.
            with contextlib.suppress(FileNotFoundError):
                if not item.is_symlink() and item.is_file():
                    size += item.stat().st_size
        return size

    @classmethod
    def _format_bytes(cls, count: int) -> str:
        value = float(count)
        units = ("B", "KB", "MB", "GB", "TB")
        for index, unit in enumerate(units):
            if value < BYTES_STEP or index == len(units) - 1:
                return f"{int(value)} {unit}" if index == 0 else f"{value:.1f} {unit}"
            value /= BYTES_STEP
        return f"{value:.1f} TB"

    @classmethod
    def _node_config(cls) -> DreamferenceConfig:
        """Loads this node's user config (`~/.config/dreamference/config.toml`), never CWD's."""
        from dreamference.config import DreamferenceConfig
        from dreamference.config.config_path_resolver import ConfigPathResolver

        return DreamferenceConfig(config_file=str(ConfigPathResolver.user_path()))

    @classmethod
    def model_list(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`model.list`: offered models with disk size, download/tensorize state and served mark."""
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware import ModelDownloader, ModelMatrixRegistry

        del inputs
        config = cls._node_config()
        assert isinstance(config, DreamferenceConfig)
        served = cls.served_model_key(config.vllm_host, config.model)
        hub = ModelDownloader.get_hf_cache_dir()
        rows: list[dict[str, object]] = []
        for key, spec in ModelMatrixRegistry.MATRIX.items():
            if not ModelMatrixRegistry.is_offered(key):
                continue
            cache_dir = hub / f"models--{spec.hf_repo_id.replace('/', '--')}"
            size_bytes = cls._dir_bytes(cache_dir)
            rows.append(
                {
                    "name": key,
                    "displayName": spec.name,
                    "repo": spec.hf_repo_id,
                    "sizeBytes": size_bytes,
                    "size": cls._format_bytes(size_bytes),
                    "minMemoryGb": spec.min_memory_gb,
                    "onDisk": ModelDownloader.is_model_downloaded(key),
                    "tensorized": ModelDownloader.is_model_tensorized(key),
                    "inUse": key == served,
                    "configured": key == config.model,
                }
            )
        disk_bytes = cls._dir_bytes(hub) + cls._dir_bytes(
            ModelDownloader.get_tensorizer_cache_dir()
        )
        return {
            "summary": f"{len(rows)} model(s)",
            "fields": {
                "models": rows,
                "diskBytes": disk_bytes,
                "servedModel": served,
                "configuredModel": config.model,
                "diffusionEnabled": ModelMatrixRegistry.diffusion_enabled(),
            },
        }

    @classmethod
    def model_download(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """Downloads registered models and reports cache growth while the job runs."""
        from dreamference.hardware import ModelDownloader, ModelMatrixRegistry
        from dreamference.node.node_model_sync import NodeModelSync

        config = cls._node_config()
        keys = (
            [
                key
                for key, spec in ModelMatrixRegistry.MATRIX.items()
                if spec.compatible_gb10 and ModelMatrixRegistry.is_offered(key)
            ]
            if inputs.get("all")
            else [str(inputs.get("model") or config.model)]
        )
        if not keys or not all(ModelMatrixRegistry.is_offered(key) for key in keys):
            return cls._refused("Select a model offered by this node.", refused="inputs")
        repos = {repo for key in keys for repo in NodeModelSync.repos(key)}
        if not inputs.get("all") and config.draft_model:
            repos.add(ModelMatrixRegistry.resolve_hf_repo(config.draft_model))
        folders = [
            ModelDownloader.get_hf_cache_dir() / NodeModelSync.folder_name(repo) / "blobs"
            for repo in repos
        ]

        try:
            with cls._track_download_bytes(folders) as report:
                paths = cls._download_snapshots(
                    keys,
                    config,
                    download_all=bool(inputs.get("all")),
                    tensorize=inputs.get("tensorize") is True,
                )
            fetched = report()
        except ValueError as error:
            return {"ok": False, "summary": str(error)}
        progress = cls._progress.get()
        if progress:
            progress(None, "Checking snapshot checksums", bytes_fetched=fetched)
        for snapshot in paths:
            problem = cls._snapshot_checksum_problem(snapshot)
            if problem:
                return {"ok": False, "summary": problem}
        path_values = [str(path) for path in paths]
        return {
            "summary": "Model download complete.",
            "fields": {
                "bytesFetched": fetched,
                "path": path_values[0] if len(paths) == 1 else path_values,
                "checksum": "verified",
            },
        }

    @classmethod
    @contextlib.contextmanager
    def _track_download_bytes(cls, folders: list[Path]) -> Iterator[Callable[[], int]]:
        def cache_bytes() -> int:
            return sum(cls._dir_bytes(folder) for folder in folders)

        initial = cache_bytes()
        progress = cls._progress.get()
        finished = Event()

        def report() -> int:
            fetched = max(0, cache_bytes() - initial)
            if progress:
                progress(None, f"{fetched} bytes fetched", bytes_fetched=fetched)
            return fetched

        def monitor() -> None:
            while not finished.wait(0.5):
                report()

        observer = Thread(target=monitor) if progress else None
        if observer:
            observer.start()
        try:
            yield report
        finally:
            finished.set()
            if observer:
                observer.join()

    @classmethod
    def _download_snapshots(
        cls, keys: list[str], config: DreamferenceConfig, *, download_all: bool, tensorize: bool
    ) -> list[Path]:
        from dreamference.hardware import ModelDownloader

        download = (
            ModelDownloader.download_model
            if download_all
            else ModelDownloader.download_with_drafter
        )
        paths = []
        for key in keys:
            if not download(key, hf_token=config.hf_token, auto_tensorize=tensorize):
                raise ValueError(f"Download failed for {key}.")
            snapshot = ModelDownloader.get_model_snapshot_dir(key)
            if snapshot is None or not ModelDownloader.is_model_downloaded(key):
                raise ValueError(f"Missing snapshot for {key}.")
            paths.append(snapshot)
        if (
            not download_all
            and config.draft_model
            and not ModelDownloader.download_model(config.draft_model, hf_token=config.hf_token)
        ):
            raise ValueError("Draft model download failed.")
        return paths

    @classmethod
    def _snapshot_checksum_problem(cls, snapshot: Path) -> str | None:
        files = [file for file in snapshot.rglob("*") if file.is_file()]
        if not files:
            return "The downloaded snapshot is empty."
        for file in files:
            blob = file.resolve()
            expected = blob.name
            if not _CACHE_CHECKSUM.fullmatch(expected):
                return f"No checksum for {file.name}."
            if cls._blob_checksum(blob, expected) != expected:
                return f"Checksum mismatch for {file.name}."
        return None

    @classmethod
    def _blob_checksum(cls, blob: Path, expected: str) -> str:
        # The Hub addresses regular Git blobs by SHA-1 over the Git blob header and data.
        # Large files and release assets are addressed by SHA-256 over just the file.
        with blob.open("rb") as stream:
            if len(expected) != GIT_BLOB_HASH_LENGTH:
                return hashlib.file_digest(stream, "sha256").hexdigest()
            digest = hashlib.sha1(usedforsecurity=False)
            digest.update(f"blob {blob.stat().st_size}\0".encode())
            for data in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(data)
            return digest.hexdigest()

    @classmethod
    def main_model_inspect(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """Returns structured checkpoint, context and drafter information."""
        import requests

        from dreamference.cli.dreamference_cli_controller import DreamferenceCLIController
        from dreamference.cli.model_deep_inspector import ModelDeepInspector
        from dreamference.hardware import (
            ModelDownloader,
            ModelMatrixRegistry,
            model_key_for_served_id,
        )

        config = cls._node_config()
        with requests.Session() as session:
            model, context = DreamferenceCLIController._inspect_resolve_model(
                session, config.vllm_host, config.model
            )
        key = model_key_for_served_id(model, config.model)
        snapshot = ModelDownloader.get_model_snapshot_dir(key) if key else None
        metadata = ModelDeepInspector._snapshot_config(key) if key else None
        spec = ModelMatrixRegistry.get_spec(key) if key else None
        if inputs.get("deep"):
            DreamferenceCLIController._inspect_main_model(argparse.Namespace(deep=True), config)
        return {
            "summary": f"Inspected {model}.",
            "fields": {
                "model": model,
                "architecture": (metadata or {}).get("architectures"),
                "sizeBytes": sum(
                    item.stat().st_size for item in snapshot.rglob("*") if item.is_file()
                )
                if snapshot
                else None,
                "context": context,
                "quantization": (metadata or {}).get("quantization_config")
                or (spec.supported_precisions if spec else None),
                "drafter": ModelMatrixRegistry.get_speculative_draft_repo(key) if key else None,
            },
        }

    @classmethod
    def model_sync(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """Reports the byte count from a successful model transfer."""
        from dreamference.node.node_model_sync import NodeModelSync

        copied: list[int] = []
        result = NodeModelSync.sync(
            str(inputs["name"]), str(inputs["model"]), on_copied=copied.append
        )
        return {
            "ok": result == 0,
            "summary": "Model sync completed." if result == 0 else "Model sync failed.",
            "fields": {"bytesCopied": sum(copied)},
        }

    @classmethod
    def model_cache_clear(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """Reports bytes removed by clearing the model and tensorizer caches."""
        return cls._clear_caches(models=True)

    @classmethod
    def tensorize_cache_clear(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """Reports bytes removed by clearing the tensorizer cache."""
        return cls._clear_caches(models=False)

    @classmethod
    def _clear_caches(cls, *, models: bool) -> dict[str, object]:
        from dreamference.hardware import ModelDownloader

        folders = [ModelDownloader.get_tensorizer_cache_dir()]
        if models:
            folders.append(ModelDownloader.get_hf_cache_dir())
        before = sum(cls._dir_bytes(folder) for folder in folders)
        ok = ModelDownloader.clear_cache() if models else ModelDownloader.clear_tensorizer_cache()
        freed = max(0, before - sum(cls._dir_bytes(folder) for folder in folders))
        return {
            "ok": ok,
            "summary": "Cache cleared." if ok else "Cache clear failed.",
            "fields": {"bytesFreed": freed},
        }

    @classmethod
    def check_model_memory(cls, model_name: str) -> dict[str, object]:
        """Checks whether `model_name` fits the host's memory budget and host-safety gates."""
        from dreamference.hardware import HardwareManager, ModelMatrixRegistry
        from dreamference.vllm_server.vllm_server_manager import VLLMServerManager

        spec = ModelMatrixRegistry.get_spec(model_name)
        required_gb = float(spec.min_memory_gb) if spec is not None else 0.0
        drafter = ModelMatrixRegistry.get_speculative_draft_repo(model_name)
        draft_key = ModelMatrixRegistry.key_for_served_id(drafter) if drafter else None
        draft_spec = ModelMatrixRegistry.get_spec(draft_key) if draft_key else None
        if draft_spec is not None:
            required_gb += float(draft_spec.min_memory_gb)
        compatible, reason = HardwareManager.check_model_compatibility(model_name)
        memory = HardwareManager.get_system_memory()
        safe = compatible
        if safe and memory.total_gb > 0 and memory.total_gb - required_gb < HOST_RESERVE_GB:
            safe = False
            reason = cls._text(
                "memory_reserve",
                model=model_name,
                reserve=f"{HOST_RESERVE_GB:.0f}",
                total=f"{memory.total_gb:.1f}",
            )
        if safe and memory.total_gb > 0 and memory.available_gb < required_gb:
            safe = False
            reason = cls._text(
                "memory_available",
                model=model_name,
                required=f"{required_gb:.1f}",
                available=f"{memory.available_gb:.1f}",
            )
        if safe and HardwareManager.gb10_on_pci():
            try:
                VLLMServerManager.check_host_safety()
            except SystemExit:
                safe = False
                reason = cls._text("host_unsafe")
        return {
            "safe": safe,
            "reason": "" if safe else reason,
            "requiredGb": required_gb,
            "availableGb": memory.available_gb,
            "totalGb": memory.total_gb,
        }

    @classmethod
    def main_model_set(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`main-model.set`: switches the configured main model after `check_model_memory`."""
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware import ModelMatrixRegistry, model_is_diffusion

        model_name = str(inputs.get("modelName", ""))
        if not ModelMatrixRegistry.is_offered(model_name):
            return {
                "ok": False,
                "refused": "inputs",
                "summary": cls._text("model_unknown", model=model_name),
                "fields": {},
            }
        if model_is_diffusion(model_name):
            return {
                "ok": False,
                "refused": "inputs",
                "summary": cls._text("model_diffusion", model=model_name),
                "fields": {},
            }
        safety = cls.check_model_memory(model_name)
        if not safety["safe"]:
            return {
                "ok": False,
                "refused": "memory",
                "summary": str(safety["reason"]),
                "fields": {"memory": safety},
            }
        from dreamference.config.config_path_resolver import ConfigPathResolver

        config = cls._node_config()
        assert isinstance(config, DreamferenceConfig)
        previous = config.model
        config.model = model_name
        config.save_config(target_path=ConfigPathResolver.user_path())
        return {
            "ok": True,
            "summary": cls._text("model_set", model=model_name, previous=previous),
            "fields": {
                "previousModel": previous,
                "model": model_name,
                "restartNeeded": True,
                "memory": safety,
            },
        }

    @classmethod
    def _adapter_base(cls) -> tuple[object, dict[str, str] | None, str | None]:
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware.adapter_verifier import AdapterVerifier
        from dreamference.node.node_identity import NodeIdentity

        if NodeIdentity.read() is None:
            return None, None, cls._text("not_a_node")
        config = cls._node_config()
        assert isinstance(config, DreamferenceConfig)
        return config, AdapterVerifier.served_base(config.vllm_host, config.model), None

    @classmethod
    def adapter_list(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`adapter.list`: installed adapters and, when asked, the release's catalogued ones."""
        from dreamference.hardware.adapter_catalog import AdapterCatalog
        from dreamference.hardware.adapter_store import AdapterStore

        _config, base, refusal = cls._adapter_base()
        if refusal is not None:
            return {"ok": False, "refused": "node", "summary": refusal, "fields": {}}
        installed = AdapterStore.entries()
        rows = [
            {
                **{
                    key: entry.get(key)
                    for key in (
                        "name",
                        "version",
                        "display_name",
                        "repo",
                        "commit",
                        "rank",
                        "trust",
                    )
                },
                "base": entry.get("base_repo"),
                "base_matches": base is not None
                and (entry.get("base_repo"), entry.get("base_revision"))
                == (base["repo"], base["revision"]),
            }
            for _, entry in sorted(installed.items())
        ]
        available = AdapterCatalog.available() if bool(inputs.get("available")) else []
        return {
            "ok": True,
            "summary": f"{len(rows)} installed adapter(s)",
            "fields": {"installed": rows, "available": available, "base": base},
        }

    @classmethod
    def adapter_install(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`adapter.install`: fetches, verifies and records an adapter without interactive stdin."""
        from dreamference.config import DreamferenceConfig
        from dreamference.hardware.adapter_installer import AdapterInstaller

        config_obj, base, refusal = cls._adapter_base()
        if refusal is not None or not isinstance(config_obj, DreamferenceConfig):
            return {"ok": False, "refused": "node", "summary": refusal or "", "fields": {}}
        name = str(inputs["name"]) if inputs.get("name") else None
        repo = str(inputs["repo"]) if inputs.get("repo") else None
        third_party = bool(inputs.get("thirdParty"))
        if (name is None) == (repo is None):
            return {
                "ok": False,
                "refused": "inputs",
                "summary": cls._text("adapter_choice"),
                "fields": {},
            }
        if third_party and repo is None:
            return {
                "ok": False,
                "refused": "inputs",
                "summary": cls._text("adapter_third_party_repo"),
                "fields": {},
            }
        commit = inputs.get("commit")
        confirmation = inputs.get("confirmation")
        if bool(repo) != bool(commit) or (third_party and not confirmation):
            return cls._refused(
                "A repository needs a full commit and a third-party install needs the manifest name.",
                refused="inputs",
            )
        pinned_repo = f"{repo}@{commit}" if repo else None
        token = str(inputs["hfToken"]) if inputs.get("hfToken") else config_obj.hf_token
        confirm = (lambda manifest: manifest.name == confirmation) if third_party else None
        try:
            entry = AdapterInstaller.install(name, pinned_repo, base, confirm=confirm, token=token)
        except ValueError as error:
            return {"ok": False, "summary": str(error), "fields": {}}
        installed = str(entry["name"])
        version = str(entry["version"])
        return {
            "ok": True,
            "summary": cls._text("adapter_installed", name=installed, version=version),
            "fields": {
                "installed": installed,
                "version": version,
                "checksum": str(entry["manifest_sha256"]),
                "trust": str(entry["trust"]),
            },
        }

    @classmethod
    def adapter_remove(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`adapter.remove`: removes an installed adapter and withdraws it from serving."""
        from dreamference.hardware.adapter_installer import AdapterInstaller
        from dreamference.vllm_server.adapter_serving import AdapterServing

        _config, _base, refusal = cls._adapter_base()
        if refusal is not None:
            return {"ok": False, "refused": "node", "summary": refusal, "fields": {}}
        name = str(inputs.get("name", ""))
        if not AdapterInstaller.remove(name):
            return {
                "ok": False,
                "summary": cls._text("adapter_missing", name=name),
                "fields": {},
            }
        AdapterServing.withdraw(name)
        return {
            "ok": True,
            "summary": cls._text("adapter_removed", name=name),
            "fields": {"removed": name},
        }

    @classmethod
    def adapter_verify(cls, inputs: Mapping[str, object]) -> dict[str, object]:
        """`adapter.verify`: verifies one or all installed adapters against signature, files and base."""
        from dreamference.hardware.adapter_installer import AdapterInstaller
        from dreamference.hardware.adapter_store import AdapterStore

        _config, base, refusal = cls._adapter_base()
        if refusal is not None:
            return {"ok": False, "refused": "node", "summary": refusal, "fields": {}}
        entries = AdapterStore.entries()
        target = str(inputs["name"]) if inputs.get("name") else None
        if target is not None:
            if target not in entries:
                return {
                    "ok": False,
                    "summary": cls._text("adapter_missing", name=target),
                    "fields": {},
                }
            entries = {target: entries[target]}
        results = [
            {"name": name, "ok": problem is None, "problem": problem or ""}
            for name, entry in sorted(entries.items())
            for problem in (AdapterInstaller.verify(entry, base),)
        ]
        failed = sum(1 for item in results if not item["ok"])
        summary = (
            cls._text("adapter_mismatch", failed=str(failed))
            if failed
            else cls._text("adapter_verified", count=str(len(results)))
        )
        return {"ok": failed == 0, "summary": summary, "fields": {"results": results}}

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
