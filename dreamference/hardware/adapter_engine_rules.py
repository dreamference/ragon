"""What an engine refuses to load in an adapter that every other check accepts.

An engine is started with its adapters on the command line, and one that it refuses there ends the
start: the model server does not come up at all. So `install` refuses such an adapter with the
engine's reason, and `server start` leaves out one that is installed already. Only what an engine
really refuses is refused here, by reading its loader at the version the recipes pin:

- ragon-serve: `load_lora_weights` in `src/core/lora.cpp`. Beside a drafter it reads
  `drafter/adapter_config.json` by the same rules; started without one it never opens that file.
  A key it does not know is ignored.
- SGLang v0.5.21: `python/sglang/srt/lora/` (`lora_config.py`, `lora.py`, `lora_manager.py`), as it
  is launched, with `--lora-strict-loading`. It never reads `rank_pattern`, `alpha_pattern`,
  `bias`, `modules_to_save`, `fan_in_fan_out` or `layers_to_transform`.

The tensors are not compared with the base's layers here: `AdapterVerifier` checks their names,
their type and their rank.
"""

import json
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.hardware.adapter_manifest import CONFIG_FILE
from dreamference.hardware.model_matrix_registry import (
    ENGINE_FEATURE_ADAPTERS,
    ENGINE_RAGON,
    ENGINE_SGLANG,
    ModelMatrixRegistry,
)

ADDED_TOKENS_FILE: Final[str] = "added_tokens.json"
BASE_CONFIG_FILE: Final[str] = "config.json"
DRAFTER_FOLDER: Final[str] = "drafter"
RAGON_MAX_RANK: Final[int] = 16
LORA: Final[str] = "LORA"
NO_BIAS: Final[str] = "none"
# In a base's `drafter`: the engine is started without one. A base that says nothing has one.
NO_DRAFTER: Final[str] = "none"


class AdapterEngineRules:
    """Says whether the engine that will be started loads an adapter's configuration."""

    @classmethod
    def engine_for(cls, model_key: str, engine: str | None = None) -> str | None:
        """The engine that would serve a model's adapters.

        Args:
            model_key: The model.
            engine: The engine configured or asked for; None is the model's default.

        Returns:
            str | None: Its name; SGLang in place of a ragon-serve build that serves no adapters,
            as `server start` then chooses; None for an unknown model.
        """
        engines = ModelMatrixRegistry.engines(model_key)
        chosen = engine.lower() if engine else (engines[0] if engines else None)
        if (
            chosen == ENGINE_RAGON
            and ENGINE_SGLANG in engines
            and not ModelMatrixRegistry.engine_has_feature(
                model_key, ENGINE_RAGON, ENGINE_FEATURE_ADAPTERS
            )
        ):
            return ENGINE_SGLANG
        return chosen

    @classmethod
    def problem(cls, folder: Path, base: dict[str, str] | None) -> str | None:
        """Why the engine of a base would refuse an adapter at load.

        Args:
            folder: The adapter's snapshot folder, its files already verified.
            base: The base (`AdapterVerifier.base_for()`), with `engine` where one is chosen and
                `drafter` as `NO_DRAFTER` where it is launched without one.

        Returns:
            str | None: The reason, or None when the engine loads it or its rules are not known.
        """
        if base is None:
            return None
        engine = cls.engine_for(base.get("key") or "", base.get("engine"))
        if engine == ENGINE_RAGON:
            reason = cls._checked(folder / CONFIG_FILE, cls._ragon)
            drafter = folder / DRAFTER_FOLDER / CONFIG_FILE
            drafts = base.get("drafter") != NO_DRAFTER
            if reason is None and drafts and drafter.is_file():
                reason = cls._checked(drafter, cls._ragon)
                reason = reason and f"{DRAFTER_FOLDER}/{reason}"
            return reason and f"ragon-serve refuses it at load: {reason}"
        if engine == ENGINE_SGLANG:
            reason = cls._checked(folder / CONFIG_FILE, cls._sglang) or cls._tokens(folder, base)
            return reason and f"SGLang refuses it at load: {reason}"
        return None

    @classmethod
    def _checked(cls, path: Path, rules: Callable[[dict[str, object]], str | None]) -> str | None:
        """Applies an engine's rules to one configuration file.

        Args:
            path: The file.
            rules: `_ragon` or `_sglang`.

        Returns:
            str | None: The reason with the file's name before it, or None.
        """
        try:
            config = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as error:
            return f"{path.name} cannot be read ({error})"
        if not isinstance(config, dict):
            return f"{path.name} is not a JSON object"
        reason = rules(config)
        return reason and f"{path.name}: {reason}"

    @classmethod
    def _ragon(cls, config: dict[str, object]) -> str | None:
        """ragon-serve's rules, in its loader's order.

        Args:
            config: The configuration.

        Returns:
            str | None: The first reason, or None.
        """
        number = cls._not_json(config)
        if number is not None:
            return f"{number} is not a JSON number"
        if config.get("peft_type", LORA) != LORA:
            return f"peft_type is {config['peft_type']!r}, not {LORA}"
        rank = config.get("r")
        if not isinstance(rank, int) or isinstance(rank, bool):
            return "r is not an integer"
        if not 1 <= rank <= RAGON_MAX_RANK:
            return f"r is {rank}, not from 1 to {RAGON_MAX_RANK}"
        alpha = config.get("lora_alpha")
        if not isinstance(alpha, int | float) or isinstance(alpha, bool):
            return "lora_alpha is not a number"
        return cls._ragon_features(config)

    @classmethod
    def _ragon_features(cls, config: dict[str, object]) -> str | None:
        """The kinds of LoRA ragon-serve does not serve.

        A switch counts as on unless it is absent, null or `false`: 0 is on. A list or a table
        counts as filled unless it is absent, null or has nothing in it.

        Args:
            config: The configuration.

        Returns:
            str | None: The first reason, or None.
        """

        def is_on(key: str) -> bool:
            return config.get(key) is not None and config[key] is not False

        def is_filled(key: str) -> bool:
            return config.get(key) is not None and config[key] not in ([], {})

        refused = (
            ("use_dora", is_on("use_dora")),
            ("rank_pattern", is_filled("rank_pattern")),
            ("alpha_pattern", is_filled("alpha_pattern")),
            ("bias", config.get("bias", NO_BIAS) != NO_BIAS),
            ("modules_to_save", is_filled("modules_to_save")),
            ("fan_in_fan_out", is_on("fan_in_fan_out")),
            ("layers_to_transform", config.get("layers_to_transform") is not None),
        )
        for key, found in refused:
            if found:
                return f"{key} is {json.dumps(config[key])[:60]}, which is not supported"
        return None

    @classmethod
    def _not_json(cls, value: object) -> str | None:
        """Finds a number that only Python writes and reads as JSON.

        Args:
            value: What `json.loads` answered.

        Returns:
            str | None: `NaN`, `Infinity` or `-Infinity`, or None.
        """
        if isinstance(value, float) and value - value != 0:
            return json.dumps(value)
        if isinstance(value, dict):
            value = list(value.values())
        if isinstance(value, list):
            return next((found for item in value if (found := cls._not_json(item))), None)
        return None

    @classmethod
    def _sglang(cls, config: dict[str, object]) -> str | None:
        """SGLang's rules for the configuration.

        Args:
            config: The configuration.

        Returns:
            str | None: The first reason, or None.
        """
        kind = config.get("peft_type")
        if not isinstance(kind, str) or kind.upper() != LORA:
            return f"peft_type is {kind!r}, not {LORA}"
        for key in ("target_modules", "r"):
            if key not in config:
                return f"{key} is missing"
        if not isinstance(config.get("lora_alpha"), int | float):
            return "lora_alpha is not a number"
        if config.get("use_dora"):
            return "use_dora is set, which is not supported"
        return None

    @classmethod
    def _tokens(cls, folder: Path, base: dict[str, str]) -> str | None:
        """SGLang's rule for added tokens: it cannot grow the base's vocabulary.

        It goes on without a file that is missing or no JSON, asks an object for its items when
        there is anything in it, and compares every ID with the size of the vocabulary as Python
        does: `100.0` as 100, and a string ends it.

        Args:
            folder: The adapter's snapshot folder.
            base: The base, whose `snapshot` holds its configuration.

        Returns:
            str | None: The reason, or None; also when the base's vocabulary is not known.
        """
        try:
            tokens = json.loads((folder / ADDED_TOKENS_FILE).read_text(encoding="utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            return None
        except (OSError, ValueError, RecursionError) as error:
            return f"{ADDED_TOKENS_FILE} cannot be read ({error})"
        reason = None if tokens in (None, "", [], {}) else cls._token_ids(tokens, base)
        return reason and f"{ADDED_TOKENS_FILE} {reason}"

    @classmethod
    def _token_ids(cls, tokens: object, base: dict[str, str]) -> str | None:
        """The rule for what the file holds.

        Args:
            tokens: What `json.loads` answered, with something in it.
            base: The base, whose `snapshot` holds its configuration.

        Returns:
            str | None: The reason, or None.
        """
        if not isinstance(tokens, dict):
            return "is not a JSON object"
        for name, at in tokens.items():
            if not isinstance(at, int | float):
                return f"gives {name!r} {json.dumps(at)[:60]}, not a number"
        size = cls._vocabulary(base)
        beyond = [name for name, at in tokens.items() if size is not None and at >= size]
        return f"adds {beyond[0]!r} beyond the base's {size} tokens" if beyond else None

    @classmethod
    def _vocabulary(cls, base: dict[str, str]) -> int | None:
        """The size SGLang compares with: the text model's, where the base has more than one.

        Args:
            base: The base, whose `snapshot` holds its configuration.

        Returns:
            int | None: None when the configuration does not say.
        """
        config = cls._object(Path(base.get("snapshot") or "") / BASE_CONFIG_FILE)
        text = config.get("text_config", config)
        size = text.get("vocab_size") if isinstance(text, dict) else None
        return size if isinstance(size, int) else None

    @classmethod
    def _object(cls, path: Path) -> dict[str, object]:
        """Reads a JSON object that may be missing.

        Args:
            path: The file.

        Returns:
            dict[str, object]: Empty when there is no such file or it holds something else.
        """
        try:
            found = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return found if isinstance(found, dict) else {}
