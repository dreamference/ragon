"""The settings Admin mode's forms edit: each field's safe range, help text and restart note.

One table, `SECTIONS`, is the source for the page (`get` answers values, ranges, help and the raw
file read-only) and for the catalogue's `settingsFields` (`settings_fields`, in the kinds the three
checkers share: `int:A..B`, `bool`). `set` refuses a value outside its range before any write.
"""

from pathlib import Path
from typing import Any, Final

from dreamference.config.admin_setting_field import Field
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.dreamference_config import DEFAULT_SPECULATIVE_TOKENS

SPECULATIVE_TOKENS_KEY: Final[str] = "num_speculative_tokens"
ENGLISH: Final[dict[str, str]] = {
    "noSection": "This section has no settings yet.",
    "unknownSection": "That section does not exist.",
    "unknownField": "That setting is not in this section.",
    "outOfRange": "The value is outside its safe range.",
    "restart": "Saved. Restart the model server for this to take effect.",
    "saved": "Saved. It takes effect without a restart.",
    "unchanged": "Nothing changed.",
}


SECTIONS: Final[dict[str, tuple[Field, ...]]] = {
    "server": (
        Field(
            "numSpeculativeTokens",
            SPECULATIVE_TOKENS_KEY,
            "int:0..16",
            None,
            "Zero disables drafting. A positive depth applies to an explicit vLLM drafter. "
            f"Blank gives an explicit vLLM drafter a depth of {DEFAULT_SPECULATIVE_TOKENS}. "
            "Without an explicit vLLM drafter, the launch recipe sets the depth.",
            True,
        ),
        Field(
            "numSchedulerSteps",
            "num_scheduler_steps",
            "int:1..64",
            8,
            "Refused: no engine takes it.",
            True,
            refused="No engine Ragon starts takes a scheduler-step count, so it cannot be set.",
        ),
        Field(
            "enablePrefixCaching",
            "enable_prefix_caching",
            "bool",
            True,
            "Reuse the cache of a prompt prefix across requests.",
            True,
        ),
        Field(
            "enableChunkedPrefill",
            "enable_chunked_prefill",
            "bool",
            True,
            "Split long prompts so decoding is not stalled.",
            True,
        ),
        Field(
            "maxAgentRuns",
            "max_running",
            "int:0..64",
            0,
            "Agent runs at once on this machine; the rest wait. 0 lets the free memory decide.",
            False,
            "agent_runs",
        ),
    ),
    "web": (),
    "nightShift": (
        Field(
            "bestOf",
            "best_of",
            "int:1..9",
            3,
            "Attempts per task; 1 is a single attempt.",
            False,
            "night",
        ),
        Field(
            "autofill",
            "autofill",
            "bool",
            False,
            "Queue bounded tasks before each run.",
            False,
            "night",
        ),
        Field(
            "autofillMax",
            "autofill_max",
            "int:1..5",
            5,
            "Tasks autofill may queue per run.",
            False,
            "night",
        ),
        Field(
            "index",
            "index",
            "bool",
            True,
            "Refresh each repository's code index before the first task.",
            False,
            "night",
        ),
    ),
    "indexes": (),
    "sidecars": (
        Field(
            "searchGeneral",
            "general",
            "bool",
            True,
            "Use general web search providers.",
            False,
            "sidecars.search",
        ),
        Field(
            "searchVerticals",
            "verticals",
            "bool",
            True,
            "Use category-specific search providers.",
            False,
            "sidecars.search",
        ),
        Field(
            "searchCacheSeconds",
            "cache_seconds",
            "int:0..120",
            30,
            "Seconds to keep results in memory. Zero disables caching.",
            False,
            "sidecars.search",
        ),
    ),
}
_MAX_BYTES: Final[int] = 65536
BOOL_KIND: Final[str] = "bool"


class AdminSettings:
    """Reads and writes the settings the Admin forms offer."""

    @classmethod
    def settings_fields(cls) -> dict[str, dict[str, str]]:
        """The catalogue's `settingsFields`: section -> field name -> kind."""
        fields = {section: {f.name: f.kind for f in rows} for section, rows in SECTIONS.items()}
        # The native Mac runner owns this field and its node-advertise.json storage.
        fields["server"]["pictureInput"] = BOOL_KIND
        return fields

    @classmethod
    def why_not(cls, field: Field, value: object) -> str | None:
        """Why `value` is not acceptable for `field` (None when it is)."""
        if field.kind == BOOL_KIND:
            return None if isinstance(value, bool) else ENGLISH["outOfRange"]
        low, high = (int(n) for n in field.kind.removeprefix("int:").split(".."))
        ok = isinstance(value, int) and not isinstance(value, bool) and low <= value <= high
        return None if ok else ENGLISH["outOfRange"]

    @classmethod
    def _stored(cls, field: Field, data: dict[str, Any]) -> object:
        source = data
        for key in field.table.split(".") if field.table else ():
            source = source.get(key, {}) if isinstance(source, dict) else {}
        stored = source.get(field.key, field.default) if isinstance(source, dict) else field.default
        if field.key == SPECULATIVE_TOKENS_KEY and stored is not None:
            # Shown as the launch config reads it: text, a Boolean or a fraction becomes a whole number.
            try:
                return int(stored)
            except (TypeError, ValueError, OverflowError):
                return stored
        return stored

    @classmethod
    def get(cls, section: str, path: Path) -> dict[str, Any]:
        """The section's values, ranges, help and the raw file (read-only text, never a secret)."""
        if section not in SECTIONS:
            return {"error": ENGLISH["unknownSection"]}
        data = ConfigFileStorageManager.load_config_dict(path) if path.is_file() else {}
        fields = [
            {
                "name": f.name,
                "kind": f.kind,
                "value": cls._stored(f, data),
                "default": f.default,
                "help": f.help,
                "restart": f.restart,
            }
            for f in SECTIONS[section]
            if not f.refused
        ]
        raw = path.read_text(encoding="utf-8")[:_MAX_BYTES] if path.is_file() else ""
        lines = [
            x
            for x in raw.splitlines()
            if not x.lstrip().lower().startswith(("hf_token", "hftoken"))
        ]
        return {
            "fields": fields,
            "raw": "\n".join(lines),
            "note": "" if fields else ENGLISH["noSection"],
        }

    @classmethod
    def value(cls, section: str, name: str, path: Path) -> int | bool | None:
        """One setting as it holds now, for the code that obeys it.

        Returns:
            Optional[Union[int, bool]]: The value, the default when it is not set, None when the
            file cannot be read or holds a value outside the range.
        """
        field = next(f for f in SECTIONS[section] if f.name == name)
        try:
            data = ConfigFileStorageManager.parse_config_file(path) if path.exists() else {}
        except Exception:  # noqa: BLE001 - every parser raises its own errors
            return None
        value = cls._stored(field, data)
        if cls.why_not(field, value) is None and isinstance(value, int):
            return value
        return None

    @classmethod
    def set(cls, section: str, values: dict[str, Any], path: Path) -> dict[str, Any]:
        """Writes `values` after checking every one; nothing is written when one is refused."""
        if section not in SECTIONS:
            return {"error": ENGLISH["unknownSection"]}
        by_name = {f.name: f for f in SECTIONS[section]}
        for name, value in values.items():
            if name not in by_name:
                return {"error": ENGLISH["unknownField"], "field": name}
            why = by_name[name].refused or cls.why_not(by_name[name], value)
            if why:
                return {"error": why, "field": name}
        if not values:
            return {"summary": ENGLISH["unchanged"], "restart": False}
        with ConfigFileStorageManager.writing(path):
            return cls._write(by_name, values, path)

    @classmethod
    def _write(
        cls, by_name: dict[str, Field], values: dict[str, Any], path: Path
    ) -> dict[str, Any]:
        """Puts checked values into the file, whose lock is held."""
        data = ConfigFileStorageManager.load_config_dict(path) if path.is_file() else {}
        for name, value in values.items():
            field = by_name[name]
            target = data
            for key in field.table.split(".") if field.table else ():
                target = target.setdefault(key, {})
                if not isinstance(target, dict):
                    return {"error": ENGLISH["outOfRange"], "field": name}
            target[field.key] = value
        ConfigFileStorageManager.save_config_dict(path, data)
        restart = any(by_name[n].restart for n in values)
        return {"summary": ENGLISH["restart" if restart else "saved"], "restart": restart}
