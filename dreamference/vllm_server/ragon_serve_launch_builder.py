"""ragon-serve's command line for a registry recipe marked `engine: ragon`.

ragon-serve is ragon-engine's HTTP server, written for the default model alone (ragon-engine
specs/DREAMFERENCE_RAGON_ENGINE_INTEGRATION.md §12, its command line in
DREAMFERENCE_RAGON_ENGINE_CLI.md §1). Everything around the engine stays what `VLLMServerManager`
builds for every engine -- the container name, the cgroup memory cap, the CPU limit, the OOM
score, the mounts and the PSI watchdog -- so this class produces only what follows the image name.
"""

import os
from typing import Any, Final

from dreamference.hardware.gpu_platform import PLATFORM_GB10, current_platform
from dreamference.hardware.model_matrix_registry import (
    ENGINE_RAGON,
    QWEN38_RAGON_IMAGE_TAKES_TELEMETRY,
    ModelMatrixRegistry,
)
from dreamference.vllm_server.sglang_launch_builder import SGLangLaunchBuilder

# The program in the image (docker/ragon-serve/Dockerfile), named after the image as SGLang's launch
# names `python3 -m sglang.launch_server`.
RAGON_SERVE_PROGRAM: Final[str] = "ragon-serve"

# The image label that carries the ragon-engine commit the binary was built from.
RAGON_ENGINE_COMMIT_LABEL: Final[str] = "ai.dreamference.ragon-engine.commit"

# ragon-serve's flag for captured CUDA graphs per speculative step.
STEP_GRAPHS_FLAG: Final[str] = "--graphs"

# The engine feature (a recipe's `engine_features`) of the KV page pool, and ragon-serve's flag for it.
KV_PAGES_FEATURE: Final[str] = "kv-pages"
KV_PAGES_FLAG: Final[str] = "--kv-pages"
# The page pool's size in MiB (a recipe's `kv_pool_mb`), given only beside `--kv-pages`.
KV_POOL_MB_FLAG: Final[str] = "--kv-pool-mb"

# Paging and fair pairing are per-launch switches. A recipe says `kv_pages` / `fair_pairing`
# (booleans; paging on in the ragon recipe since 0.9.10, off on a DGX Spark), and a night arm overrides either
# with the environment (`DREAMFERENCE_RAGON_PAGING=0|1`, `DREAMFERENCE_RAGON_FAIR_PAIRING=0|1`) so one
# image serves every arm. The flags go in explicitly, the default value too, so `docker inspect` names
# the arm. `--no-kv-pages` exists on an engine with the "paging-switch" feature (the page pool became
# ragon-serve's default there, off by owner decision, so the flag is the only way to say flat);
# `--fair-pairing 1|0` on one with "fair-pairing".
PAGING_SWITCH_FEATURE: Final[str] = "paging-switch"
FAIR_PAIRING_FEATURE: Final[str] = "fair-pairing"
SWITCH_ON: Final[str] = "1"
SWITCH_OFF: Final[str] = "0"
NO_KV_PAGES_FLAG: Final[str] = "--no-kv-pages"
FAIR_PAIRING_FLAG: Final[str] = "--fair-pairing"
PAGING_ENV: Final[str] = "DREAMFERENCE_RAGON_PAGING"
FAIR_PAIRING_ENV: Final[str] = "DREAMFERENCE_RAGON_FAIR_PAIRING"

# The engine's own variable for the grammars of structured output, read inside the container, where
# only "0" turns them off. No recipe sets it: the default of the pinned engine holds. On a DGX Spark the
# same variable around `server start` goes into the container, for that launch, and any other image
# (`--docker-image`) gets "0": an engine before the pin holds ordinary tool calls to a grammar.
STRUCTURED_ENV: Final[str] = "RAGON_STRUCTURED"

# ragon-serve's switch for image input (`--vision on|off`, on by default), which an engine with
# the "kv-pages" feature takes and an older one exits 2 on. A recipe with `vision: True` says
# `--vision on`, so the start never depends on the engine's default, /model_info reports
# image understanding and the launcher
# declares image input; `vision: False` turns the tower off, so the launcher declares text
# input only. Either way the plan-only check is asked with the same flag, so the tower's scratch and
# its embedding cache are in the plan exactly when the launch has them.
VISION_FLAG: Final[str] = "--vision"
VISION_ON: Final[str] = "on"
VISION_OFF: Final[str] = "off"

# ragon-serve's flag for the telemetry writer's socket, and the socket's name in the writer's
# directory (one per component, ragon-rs/log/src/telemetry/ipc.rs).
TELEMETRY_FLAG: Final[str] = "--telemetry"
TELEMETRY_SOCKET: Final[str] = "engine.sock"

# What `owned_by` says in ragon-serve's /v1/models.
RAGON_SERVE_OWNER: Final[str] = "ragon-engine"


class RagonServeLaunchBuilder:
    """Builds ragon-serve's command line from a model's registry recipe."""

    @classmethod
    def is_ragon(cls, recipe: dict[str, Any]) -> bool:
        """Tells whether a recipe asks for ragon-engine.

        Args:
            recipe: The model's launch recipe.

        Returns:
            bool: True for `engine: ragon`.
        """
        return ModelMatrixRegistry.engine_of(recipe) == ENGINE_RAGON

    @staticmethod
    def drafts(recipe: dict[str, Any]) -> bool:
        """Tells whether a recipe has its engine launched with a drafter.

        Args:
            recipe: The recipe as it is launched, without its drafter where that was left out.

        Returns:
            bool: True when it names one, which is when `server_args()` gives `--draft`.
        """
        return bool((recipe.get("speculative_config") or {}).get("model"))

    @classmethod
    def runs_alone(cls, recipe: dict[str, Any]) -> bool:
        """Tells whether a recipe asks for ragon-engine and leaves it without a drafter.

        Args:
            recipe: As for `drafts()`.

        Returns:
            bool: True when ragon-serve then reads nothing an adapter has for a drafter.
        """
        return cls.is_ragon(recipe) and not cls.drafts(recipe)

    @classmethod
    def takes_telemetry(cls, image: str) -> bool:
        """Tells whether the image's engine knows `--telemetry`; an older one exits 2 on it.

        Args:
            image: The image that is started, the pinned one or the user's.

        Returns:
            bool: What the registry says of a pinned image; False for any other.
        """
        return QWEN38_RAGON_IMAGE_TAKES_TELEMETRY.get(image, False)

    @classmethod
    def switch(cls, recipe: dict[str, Any], key: str, env_name: str, default: bool) -> bool:
        """Reads one per-launch switch: the environment, then the recipe, then the default.

        Args:
            recipe: The model's launch recipe.
            key: The recipe's key (`kv_pages`, `fair_pairing`).
            env_name: The environment variable a night arm sets (`0`/`1`; anything else is ignored).
            default: The value when neither names it.

        Returns:
            bool: Whether the switch is on for this launch.
        """
        env = os.environ.get(env_name, "").strip()
        if env in (SWITCH_OFF, SWITCH_ON):
            return env == SWITCH_ON
        value = recipe.get(key)
        return value if isinstance(value, bool) else default

    @classmethod
    def with_grammar_switch(cls, recipe: dict[str, Any], image: str) -> dict[str, Any]:
        """Settles the grammar variable of a DGX Spark's container, once.

        The variable around `server start` wins over the recipe's own `env`. The value goes in as it
        is: the engine alone reads it. With neither, the recipe's own image keeps its engine's default and
        any other image gets "0".

        Args:
            recipe: The model's launch recipe (`engine: ragon`).
            image: The container image this launch runs.

        Returns:
            dict[str, Any]: A copy with the variable, or the recipe itself when nothing is to be set or
                the platform is another one.
        """
        if current_platform() != PLATFORM_GB10:
            return recipe
        env = recipe.get("env") or {}
        value = os.environ.get(STRUCTURED_ENV, env.get(STRUCTURED_ENV))
        if value is None and image != recipe.get("docker_image"):
            value = SWITCH_OFF
        if value is None:
            return recipe
        return {**recipe, "env": {**env, STRUCTURED_ENV: value}}

    @classmethod
    def sessions_and_batch(cls, recipe: dict[str, Any]) -> tuple[int | None, int | None]:
        """Resolves the sessions and the batch of the layout this launch gets.

        Paged, the recipe's own; flat, its `flat_sessions` and `flat_batch`, never more than its own,
        so that a session cut still applies.

        Args:
            recipe: The model's launch recipe (`engine: ragon`).

        Returns:
            tuple[int | None, int | None]: Sessions and batch; None where the recipe names none.
        """
        sessions, batch = recipe.get("sessions"), recipe.get("batch")
        flat = recipe.get("flat_sessions")
        if sessions and flat and not cls.switch(recipe, "kv_pages", PAGING_ENV, True):
            sessions = min(int(sessions), int(flat))
            batch = min(int(batch or sessions), int(recipe.get("flat_batch") or sessions), sessions)
        return sessions, batch

    @classmethod
    def server_args(
        cls,
        hf_model: str,
        recipe: dict[str, Any],
        port: int,
        max_model_len: int | None,
        host: str = "0.0.0.0",
    ) -> list[str]:
        """Builds everything after the image name.

        The checkpoint and the drafter go in as snapshot directories in the container's view of
        the HuggingFace hub, at the recipe's pinned revisions, as for SGLang. The chat template is
        compiled into the engine (the checkpoint's with Ragon's patches), so no template file
        is passed; ragon-serve has no flag for one, nor for an API key or a memory fraction.

        Args:
            hf_model: HuggingFace repository ID of the target model; also the served model id,
                which `model_key_for_served_id` maps back to the registry entry.
            recipe: The model's launch recipe (`engine: ragon`).
            port: Port to serve on.
            max_model_len: Context length (`--max-context`); None leaves ragon-serve's default.
            host: Address to serve on: every interface, or loopback behind the model gate.

        Returns:
            list[str]: The command, starting with `ragon-serve`.
        """
        args: list[str] = [
            RAGON_SERVE_PROGRAM,
            "--model",
            SGLangLaunchBuilder.snapshot_path(hf_model, recipe.get("revision")),
            "--served-model-name",
            hf_model,
            "--host",
            host,
            "--port",
            str(port),
        ]
        if max_model_len:
            args.extend(["--max-context", str(max_model_len)])
        if cls.drafts(recipe):
            speculative = recipe["speculative_config"]
            args.extend(
                [
                    "--draft",
                    SGLangLaunchBuilder.snapshot_path(
                        str(speculative["model"]), speculative.get("revision")
                    ),
                ]
            )
            if speculative.get("num_speculative_tokens"):
                args.extend(["--draft-block", str(speculative["num_speculative_tokens"])])
        if KV_PAGES_FEATURE in (recipe.get("engine_features") or []):
            args.extend(cls._paged_engine_args(recipe))
        args.extend(cls._engine_asset_args(recipe))
        args.extend(str(a) for a in recipe.get("extra_args") or [])
        return args

    @classmethod
    def _engine_asset_args(cls, recipe: dict[str, Any]) -> list[str]:
        """The flags that point ragon-serve at its assets (the sparse drafter head), at their pins.

        An asset applies when the recipe's build lists its feature, as `get_engine_assets` decides.
        Without the flag the engine falls back to the full drafter head ("drafter head: full"),
        1-2 ms a step slower, so every launch the builder makes carries it.

        Args:
            recipe: The model's launch recipe (`engine: ragon`).

        Returns:
            list[str]: `<flag> <snapshot path>` per applicable asset, possibly empty.
        """
        features = set(recipe.get("engine_features") or [])
        args: list[str] = []
        for asset in recipe.get("engine_assets") or []:
            if asset.get("engine") != ENGINE_RAGON or asset.get("feature") not in features:
                continue
            if asset.get("flag") and asset.get("repo"):
                args.extend(
                    [
                        str(asset["flag"]),
                        SGLangLaunchBuilder.snapshot_path(
                            str(asset["repo"]), asset.get("revision")
                        ),
                    ]
                )
        return args

    @classmethod
    def _paged_engine_args(cls, recipe: dict[str, Any]) -> list[str]:
        """Builds what only an engine with the page pool is given: sessions, KV layout, vision, pairing.

        The sessions and the batch are the recipe's, paged or flat; given both and the context, the
        engine sizes nothing and refuses a start it cannot hold. Paging is a per-launch switch, and
        the layout follows the switch as resolved: paged, the recipe's pool size (`kv_pool_mb`) goes
        in as `--kv-pool-mb`; flat, it never does (the engine refuses it beside `--no-kv-pages`).

        Args:
            recipe: The model's launch recipe, its `engine_features` naming "kv-pages".

        Returns:
            list[str]: The arguments, in launch order.
        """
        features = recipe.get("engine_features") or []
        paged = cls.switch(recipe, "kv_pages", PAGING_ENV, True)
        sessions, batch = cls.sessions_and_batch(recipe)
        args: list[str] = []
        if sessions:
            args.extend(["--sessions", str(sessions)])
        if batch:
            args.extend(["--batch", str(batch)])
        if paged:
            args.append(KV_PAGES_FLAG)
            if recipe.get("kv_pool_mb"):
                args.extend([KV_POOL_MB_FLAG, str(recipe["kv_pool_mb"])])
        elif PAGING_SWITCH_FEATURE in features:
            args.append(NO_KV_PAGES_FLAG)
        if FAIR_PAIRING_FEATURE in features:
            fair = cls.switch(recipe, "fair_pairing", FAIR_PAIRING_ENV, False)
            args.extend([FAIR_PAIRING_FLAG, SWITCH_ON if fair else SWITCH_OFF])
        if isinstance(recipe.get("vision"), bool):
            args.extend([VISION_FLAG, VISION_ON if recipe["vision"] else VISION_OFF])
        return args

    @classmethod
    def server_args_of(cls, argv: list[str]) -> list[str] | None:
        """Finds ragon-serve's own arguments in a container's command line.

        Args:
            argv: A `docker run` command or a container's argv.

        Returns:
            list[str] | None: What follows `ragon-serve`, or None when it is not a ragon-serve launch.
        """
        if RAGON_SERVE_PROGRAM not in argv:
            return None
        return argv[argv.index(RAGON_SERVE_PROGRAM) + 1 :]

    @classmethod
    def facts(cls, image: str, labels: dict[str, str], args: list[str]) -> dict[str, str]:
        """What `server status` reports about a running ragon-serve.

        Args:
            image: The container's image.
            labels: The image's labels (the engine commit is one).
            args: ragon-serve's own arguments (`server_args_of`).

        Returns:
            dict[str, str]: Label to value, formatted for display.
        """

        def value(name: str) -> str | None:
            return args[args.index(name) + 1] if name in args[:-1] else None

        commit = str(labels.get(RAGON_ENGINE_COMMIT_LABEL) or "unknown")
        drafter = value("--draft")
        drafter_name = drafter.rsplit("/snapshots/", 1)[0].rsplit("/", 1)[-1] if drafter else ""
        return {
            "Image": image or "Unknown",
            "Engine": f"ragon-serve (ragon-engine {commit[:12]})",
            "Max Model Len": value("--max-context") or "ragon-serve's default",
            "Speculative": (
                f"DFlash2, block {value('--draft-block') or 'default'}, via {drafter_name}"
                if drafter
                else "Disabled"
            ),
            "Step graphs": "On" if STEP_GRAPHS_FLAG in args else "Off",
            **(
                {"Sessions": f"{value('--sessions')} (batch {value('--batch') or 'default'})"}
                if value("--sessions")
                else {}
            ),
            **({"KV cache": "Paged"} if KV_PAGES_FLAG in args else {}),
            **({"KV cache": "Flat"} if NO_KV_PAGES_FLAG in args else {}),
            **(
                {"Fair pairing": "On" if value(FAIR_PAIRING_FLAG) == SWITCH_ON else "Off"}
                if value(FAIR_PAIRING_FLAG)
                else {}
            ),
            **({"Image input": "On"} if value(VISION_FLAG) == VISION_ON else {}),
            **(
                {"Image input": "Off (--engine sglang reads images)"}
                if value(VISION_FLAG) == VISION_OFF
                else {}
            ),
        }
