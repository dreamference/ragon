"""Admin runner handlers for server options, diffusion model, settings read and Signal bridges."""

from __future__ import annotations

import contextlib
import json
import os
import re
import shlex
import subprocess
from collections.abc import Callable, Mapping
from pathlib import Path
from typing import Any, ClassVar, Final

from dreamference.config.admin_settings import AdminSettings
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.config.dreamference_config import DreamferenceConfig
from dreamference.hardware import ModelMatrixRegistry, model_is_diffusion

Handler = Callable[[Mapping[str, Any]], dict[str, Any]]
DEFAULT_VLLM_DOCKER_IMAGE: Final[str] = "vllm/vllm-openai:latest"

SERVER_OPTIONS: Final[str] = "server.options"
DIFFUSION_MODEL_SET: Final[str] = "diffusion-model.set"
SETTINGS_GET: Final[str] = "settings.get"
SIGNAL_STATUS: Final[str] = "signal.status"
SIGNAL_SETUP: Final[str] = "signal.setup"
SIGNAL_START: Final[str] = "signal.start"
SIGNAL_STOP: Final[str] = "signal.stop"
SIGNAL_TRUST: Final[str] = "signal.trust"
SIGNAL_REMOVE: Final[str] = "signal.remove"
SIGNAL_DELIVERY: Final[str] = "signal.delivery"

SIGNAL_DEFAULT_INSTANCE: Final[str] = "default"
SIGNAL_RESERVED_NAMES: Final[frozenset[str]] = frozenset({SIGNAL_DEFAULT_INSTANCE, "bridge"})
SIGNAL_ACCOUNT_PREFIX: Final[str] = "ragon-signal"
SIGNAL_NAME_RE: Final[re.Pattern[str]] = re.compile(r"^[a-z][a-z0-9-]{0,11}$")
SIGNAL_QR_RE: Final[re.Pattern[str]] = re.compile(r"sgnl://linkdevice\?[^\s]+")
SIGNAL_OUTPUT_LIMIT: Final[int] = 64 * 1024
SIGNAL_TIMEOUT_S: Final[int] = 60
# `sudo` (and sudo-rs) with no terminal to ask for a password at.
SIGNAL_SUDO_REFUSED_RE: Final[re.Pattern[str]] = re.compile(
    r"sudo(-rs)?: .*(terminal|password|authentication|askpass)"
)
SERVER_START_ACTION: Final[str] = "server.start"
SERVER_ENGINES_LIST: Final[str] = "server.engines"
SERVER_IMAGES_LIST: Final[str] = "server.images"
SIGNAL_INSTANCES_LIST: Final[str] = "signal.instances"
SIGNAL_UNTRUSTED_LIST: Final[str] = "signal.untrusted"
DOCKER_NONE_MARKER: Final[str] = "<none>"
ERROR_KEY: Final[str] = "error"
SYSTEM_ROOT: Final[Path] = Path("/")

STATIC_SERVER_CHOICES: Final[dict[str, tuple[str, ...]]] = {
    "server.engines": ("ragon", "sglang"),
    "server.quantization": ("fp8", "int8", "awq", "nvfp4", "none"),
    "server.attention-backend": ("auto", "FLASHINFER", "FLASH_ATTN"),
    "server.kv-cache-dtype": ("auto", "fp8"),
    "server.moe-backend": ("flashinfer-b12x", "marlin", "triton", "cutlass"),
    "server.tool-call-parser": ("qwen3_xml", "hermes", "pythonic", "llama3_json"),
    "server.reasoning-parser": ("qwen3", "deepseek_r1"),
    "server.guided-decoding-backend": ("auto", "xgrammar", "guidance"),
}
DELIVERY_MODES: Final[frozenset[str]] = frozenset({"edit", "messages"})


class AdminSignalServerActions:
    """Structured local handlers for server options, diffusion model, settings and Signal."""

    SIGNAL_ROOT: ClassVar[Path] = Path("/")

    @classmethod
    def runner_handlers(cls) -> dict[str, Handler]:
        """Catalogue action IDs handled by this module."""
        return {
            SERVER_OPTIONS: cls.server_options,
            DIFFUSION_MODEL_SET: cls.diffusion_model_set,
            SETTINGS_GET: cls.settings_get,
            SIGNAL_STATUS: cls.signal_status,
            SIGNAL_SETUP: cls.signal_setup,
            SIGNAL_START: cls.signal_start,
            SIGNAL_STOP: cls.signal_stop,
            SIGNAL_TRUST: cls.signal_trust,
            SIGNAL_REMOVE: cls.signal_remove,
            SIGNAL_DELIVERY: cls.signal_delivery,
        }

    @staticmethod
    def _refused(message: str, code: str = "inputs") -> dict[str, Any]:
        from dreamference.admin.runner import AdminRunner

        return AdminRunner._refused(message, refused=code)

    @staticmethod
    def _ragon_executable() -> str:
        from dreamference.runner.codex_branded_builder import CodexBrandedBuilder

        return CodexBrandedBuilder.executable_path()

    @classmethod
    def _docker_image_tags(cls) -> list[str]:
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            proc = subprocess.run(
                ["docker", "image", "ls", "--format", "{{.Repository}}:{{.Tag}}"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=5,
                check=False,
            )
            if proc.returncode == 0:
                return [raw.strip() for raw in proc.stdout.splitlines() if raw.strip()]
        return []

    @classmethod
    def _local_server_images(cls) -> list[str]:
        images = [DEFAULT_VLLM_DOCKER_IMAGE]
        for recipe in ModelMatrixRegistry.MATRIX.values():
            pinned = recipe.get("docker_image") if isinstance(recipe, Mapping) else None
            if isinstance(pinned, str) and pinned and pinned not in images:
                images.append(pinned)
        for tag in cls._docker_image_tags():
            if DOCKER_NONE_MARKER not in tag and tag not in images:
                images.append(tag)
        return images

    @classmethod
    def server_option_lists(cls) -> dict[str, list[str]]:
        """Allowed values of every `pick:server.*` catalogue field."""
        options: dict[str, list[str]] = {
            SERVER_ENGINES_LIST: list(STATIC_SERVER_CHOICES[SERVER_ENGINES_LIST]),
            SERVER_IMAGES_LIST: cls._local_server_images(),
        }
        for key, values in STATIC_SERVER_CHOICES.items():
            if key != SERVER_ENGINES_LIST:
                options[key] = list(values)
        return options

    @classmethod
    def server_options(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`server.options`: allowed values of every `pick:server.*` input."""
        del inputs
        options = cls.server_option_lists()
        items = [
            {"id": key, "name": key, "values": ",".join(values), "count": len(values)}
            for key, values in options.items()
        ]
        return {
            "ok": True,
            "summary": f"{len(items)} server option list(s)",
            "fields": {"options": options, "items": items},
        }

    @classmethod
    def offered_models(cls) -> list[str]:
        """Models valid for `pick:model.list` checks including offered and diffusion models."""
        from dreamference.admin.local_reads import AdminLocalReads
        from dreamference.admin.unread_list_error import UnreadListError

        seen: list[str] = []
        with contextlib.suppress(UnreadListError):  # the registry's models need no folder
            seen.extend(AdminLocalReads.choices("model.list"))
        for key in sorted(ModelMatrixRegistry.MATRIX):
            if (model_is_diffusion(key) or ModelMatrixRegistry.is_offered(key)) and key not in seen:
                seen.append(key)
        return seen

    @classmethod
    def diffusion_model_set(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`diffusion-model.set`: updates the configured diffusion model when diffusion is on."""
        if not ModelMatrixRegistry.diffusion_enabled():
            return cls._refused("Diffusion sidecar is switched off.", code="unavailable")
        name = str(inputs.get("name") or "").strip()
        if not name or not model_is_diffusion(name):
            return cls._refused("That model is not a diffusion model in the registry.")
        config = DreamferenceConfig(config_file=str(ConfigPathResolver.user_path()))
        previous = config.diffusion_model
        config.diffusion_model = name
        config.save_config()
        changed = previous != name
        return {
            "ok": True,
            "summary": f"Diffusion model set to '{name}'.",
            "fields": {
                "previous": previous,
                "model": name,
                "changed": changed,
                "restartRequired": changed,
            },
        }

    @classmethod
    def settings_get(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`settings.get`: safe ranges, help, values and secret-free raw view for one section."""
        from dreamference.hardware.support_bundle import SupportBundle

        section = str(inputs.get("section") or "").strip()
        got = AdminSettings.get(section, ConfigPathResolver.user_path())
        if ERROR_KEY in got:
            return cls._refused(str(got[ERROR_KEY]))
        fields_list = list(got["fields"])
        note = str(got["note"])
        summary = note or f"{len(fields_list)} setting(s) in {section}"
        return {
            "ok": True,
            "summary": summary,
            "fields": {
                "section": section,
                "fields": fields_list,
                "items": fields_list,
                "raw": SupportBundle.scrub_toml_text(str(got["raw"]))[0],
                "note": note,
            },
        }

    @staticmethod
    def _valid_signal_instance_name(name: str) -> bool:
        return bool(SIGNAL_NAME_RE.fullmatch(name)) and name not in SIGNAL_RESERVED_NAMES

    @classmethod
    def _instance_from_dir(cls, entry: Path) -> str | None:
        if not entry.is_dir() or entry.is_symlink():
            return None
        if entry.name == SIGNAL_ACCOUNT_PREFIX:
            return SIGNAL_DEFAULT_INSTANCE
        if entry.name.startswith(f"{SIGNAL_ACCOUNT_PREFIX}-"):
            suffix = entry.name.removeprefix(f"{SIGNAL_ACCOUNT_PREFIX}-")
            if cls._valid_signal_instance_name(suffix):
                return suffix
        return None

    @classmethod
    def signal_instances(cls) -> list[str]:
        """Configured Signal bridge instance names on this node (`default` first)."""
        var_lib = cls.SIGNAL_ROOT / "var" / "lib"
        if not var_lib.is_dir():
            return []
        try:
            entries = sorted(var_lib.iterdir())
        except OSError:
            return []
        names = [inst for entry in entries if (inst := cls._instance_from_dir(entry)) is not None]
        return sorted(names, key=lambda item: (item != SIGNAL_DEFAULT_INSTANCE, item))

    @classmethod
    def _signal_runtime_status(cls, instance: str) -> dict[str, Any]:
        folder = (
            SIGNAL_ACCOUNT_PREFIX
            if instance == SIGNAL_DEFAULT_INSTANCE
            else f"{SIGNAL_ACCOUNT_PREFIX}-{instance}"
        )
        status_path = cls.SIGNAL_ROOT / "run" / folder / "status.json"
        if not status_path.is_file():
            return {}
        try:
            parsed = json.loads(status_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}
        return parsed if isinstance(parsed, dict) else {}

    @classmethod
    def _signal_unit_active(cls, instance: str, status: Mapping[str, Any]) -> bool:
        if cls.SIGNAL_ROOT != SYSTEM_ROOT:
            return status.get("running") is True
        unit = (
            f"{SIGNAL_ACCOUNT_PREFIX}.service"
            if instance == SIGNAL_DEFAULT_INSTANCE
            else f"{SIGNAL_ACCOUNT_PREFIX}@{instance}.service"
        )
        with contextlib.suppress(OSError, subprocess.SubprocessError):
            proc = subprocess.run(
                ["systemctl", "is-active", "--quiet", unit],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                timeout=5,
                check=False,
            )
            return proc.returncode == 0
        return False

    @staticmethod
    def _untrusted_from_status(status: Mapping[str, Any]) -> list[str]:
        items: list[str] = []
        raw_list = status.get("untrustedIdentities")
        if isinstance(raw_list, list):
            items.extend(item for item in raw_list if isinstance(item, str) and item)
        refusals = status.get("identityRefusals")
        if isinstance(refusals, int) and refusals > 0:
            items.append(str(status.get("owner") or "owner"))
        return items

    @classmethod
    def untrusted_identities(cls, instance: str | None = None) -> list[str]:
        """Untrusted Signal identities reported by the running bridge status file(s)."""
        targets = [instance] if instance else (cls.signal_instances() or [SIGNAL_DEFAULT_INSTANCE])
        found: list[str] = []
        for inst in targets:
            for item in cls._untrusted_from_status(cls._signal_runtime_status(inst)):
                if item not in found:
                    found.append(item)
        return found

    @classmethod
    def signal_status(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.status`: structured status of each Signal bridge instance on this node."""
        del inputs
        instances = cls.signal_instances()
        rows: list[dict[str, Any]] = []
        for inst in instances:
            status = cls._signal_runtime_status(inst)
            unit_up = cls._signal_unit_active(inst, status)
            running = unit_up and status.get("running") is True
            rows.append(
                {
                    "id": inst,
                    "name": inst,
                    "running": running,
                    "unitActive": unit_up,
                    "mode": str(status.get("mode") or "unknown"),
                    "user": status.get("user") if isinstance(status.get("user"), str) else None,
                    "ownerPaired": status.get("ownerPaired") is True,
                    "webConnected": status.get("webConnected") is True,
                    "airgapped": status.get("airgapped") is True,
                    "identityRefusals": (
                        int(status["identityRefusals"])
                        if isinstance(status.get("identityRefusals"), int)
                        else 0
                    ),
                    "bridgeVersion": (
                        str(status["bridgeVersion"])
                        if isinstance(status.get("bridgeVersion"), str)
                        else None
                    ),
                    "signalCliVersion": (
                        str(status["signalCliVersion"])
                        if isinstance(status.get("signalCliVersion"), str)
                        else None
                    ),
                }
            )
        summary = (
            f"{len(rows)} Signal bridge(s)"
            if rows
            else "Ragon over Signal is not set up on this node."
        )
        return {
            "ok": True,
            "summary": summary,
            "fields": {"instances": rows, "items": rows},
        }

    @classmethod
    def _run_signal_cli(
        cls, args: list[str], *, stdin_text: str | None = None
    ) -> tuple[bool, str, str]:
        command = [cls._ragon_executable(), "signal", *args]
        try:
            proc = subprocess.run(
                command,
                input=stdin_text.encode("utf-8") if stdin_text is not None else None,
                stdin=None if stdin_text is not None else subprocess.DEVNULL,
                capture_output=True,
                # `sudo`'s refusal is recognised by its English words.
                env={**os.environ, "LC_ALL": "C.UTF-8"},
                timeout=SIGNAL_TIMEOUT_S,
                check=False,
            )
        except OSError:
            return False, "Signal command is unavailable on this node.", ""
        except subprocess.SubprocessError:
            return False, "Signal command timed out.", ""
        combined = (proc.stdout + proc.stderr)[:SIGNAL_OUTPUT_LIMIT].decode(
            "utf-8", errors="replace"
        )
        lines = [line.strip() for line in combined.splitlines() if line.strip()]
        summary = lines[-1] if lines else ("Done." if proc.returncode == 0 else "Failed.")
        if proc.returncode != 0 and any(SIGNAL_SUDO_REFUSED_RE.match(line) for line in lines):
            typed = shlex.join(["ragon", "signal", *args])
            summary = (
                "This needs sudo, which asks for a password on this node:"
                f" run `{typed}` in a terminal on the node."
            )
        return proc.returncode == 0, summary, combined

    @staticmethod
    def _name_flags(inputs: Mapping[str, Any]) -> tuple[str, list[str]]:
        raw = inputs.get("name")
        if isinstance(raw, str) and raw.strip():
            clean = raw.strip()
            return clean, ["--name", clean]
        return SIGNAL_DEFAULT_INSTANCE, []

    @classmethod
    def signal_setup(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.setup`: runs `ragon signal setup`, emitting any device-link URI via `once.qr`."""
        from dreamference.admin.runner import AdminRunner

        inst, args = cls._name_flags(inputs)
        if inputs.get("refresh") is True:
            args = ["setup", "--refresh", *args]
        else:
            args = ["setup", *args]
            number = inputs.get("number")
            if isinstance(number, str) and number.strip():
                args.extend(["--number", number.strip()])
                if inputs.get("voice") is True:
                    args.append("--voice")
        if inputs.get("dryRun") is True:
            args.append("--dry-run")
        ok, summary, combined = cls._run_signal_cli(args)
        match = SIGNAL_QR_RE.search(combined)
        if ok and match is not None:
            AdminRunner.emit_once("qr", match.group(0))
            summary = f"Signal bridge '{inst}' link code ready."
        return {
            "ok": ok,
            "summary": summary,
            "fields": {"instance": inst, "changed": ok and inputs.get("dryRun") is not True},
        }

    @classmethod
    def signal_start(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.start`: starts a configured Signal bridge instance."""
        inst, flags = cls._name_flags(inputs)
        ok, summary, _ = cls._run_signal_cli(["start", *flags])
        return {"ok": ok, "summary": summary, "fields": {"instance": inst, "changed": ok}}

    @classmethod
    def signal_stop(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.stop`: stops a configured Signal bridge instance."""
        inst, flags = cls._name_flags(inputs)
        ok, summary, _ = cls._run_signal_cli(["stop", *flags])
        return {"ok": ok, "summary": summary, "fields": {"instance": inst, "changed": ok}}

    @classmethod
    def signal_trust(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.trust`: trusts the verified new safety number for an untrusted identity."""
        inst, flags = cls._name_flags(inputs)
        identity = str(inputs.get("identity") or "").strip()
        if not identity or identity not in cls.untrusted_identities(inst if flags else None):
            return cls._refused("That Signal identity has no pending safety-number change.")
        ok, summary, _ = cls._run_signal_cli(["trust", *flags], stdin_text="y\n")
        return {
            "ok": ok,
            "summary": summary,
            "fields": {"instance": inst, "identity": identity, "changed": ok},
        }

    @classmethod
    def signal_remove(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.remove`: removes and unlinks a Signal bridge instance."""
        inst, flags = cls._name_flags(inputs)
        ok, summary, _ = cls._run_signal_cli(["remove", *flags])
        return {"ok": ok, "summary": summary, "fields": {"instance": inst, "changed": ok}}

    @classmethod
    def signal_delivery(cls, inputs: Mapping[str, Any]) -> dict[str, Any]:
        """`signal.delivery`: sets reply delivery mode (`edit` or `messages`) on an instance."""
        inst, flags = cls._name_flags(inputs)
        mode = str(inputs.get("mode") or "").strip()
        if mode not in DELIVERY_MODES:
            return cls._refused("Delivery mode must be 'edit' or 'messages'.")
        ok, summary, _ = cls._run_signal_cli(["delivery", mode, *flags])
        return {
            "ok": ok,
            "summary": summary,
            "fields": {"instance": inst, "mode": mode, "changed": ok},
        }

    @classmethod
    def apply_picker_lists(
        cls, action: str, lists: Mapping[str, Any] | None, resolved: dict[str, Any]
    ) -> None:
        """Populates default live picker lists for diffusion, server start and Signal actions."""
        if lists is not None:
            return
        if action == DIFFUSION_MODEL_SET:
            resolved.setdefault("model.list", cls.offered_models())
        if action == SERVER_START_ACTION:
            for key, values in cls.server_option_lists().items():
                resolved.setdefault(key, values)
        if action.startswith("signal."):
            resolved.setdefault(SIGNAL_INSTANCES_LIST, cls.signal_instances())
            resolved.setdefault(SIGNAL_UNTRUSTED_LIST, cls.untrusted_identities())

    @classmethod
    def choices(cls, list_name: str) -> list[str] | None:
        """Resolves live picker lists owned by this module, or None for other lists."""
        if list_name == SIGNAL_INSTANCES_LIST:
            return cls.signal_instances()
        if list_name == SIGNAL_UNTRUSTED_LIST:
            return cls.untrusted_identities()
        server_lists = cls.server_option_lists()
        if list_name in server_lists:
            return server_lists[list_name]
        return None
