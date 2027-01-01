"""Applies the host settings `VLLMServerManager.check_host_safety()` demands (`ragon-admin host check|setup`).

It also checks, and fixes, one thing `check_host_safety()` does not look at, because it is the
agent's prerequisite and not the model's: whether bubblewrap can create a sandbox from an ordinary
login. `SandboxPrerequisite` asks about the same fix on every `ragon-admin` run. And one that is the
node's: Wi-Fi power saving, which loses the multicast mDNS clients find a node by (`WifiPowerSave`).
And its sibling: NetworkManager's retry limit and stuck reconnects, which strand a node off the LAN
after a router outage (`NetworkRetryForever`).

`check_host_safety()` refuses to load a model on a machine without sysstat, an armed OOM handler,
64 GB of swap and two raised sysctls, and until recently it only printed the `sudo` lines: a
fresh GB10 could not load a model until its owner had copied five commands by hand. This class
runs them. It decides nothing itself: every reading comes from the same helpers the check uses, so
the two cannot disagree about what "safe" means, and the check stays the gate.

Everything here changes the machine outside the user's home, so each command is printed before it
runs and sudo prompts on the terminal. Where sudo cannot prompt, the commands are only printed,
unless sudo needs no password (root, a NOPASSWD rule, or the timestamp `install.sh` keeps fresh),
in which case they run with `sudo -n`. `--yes` (`setup(yes=True)`, what `install.sh` calls) never
waits for input: it runs them with `sudo -n` or not at all.

A setup must survive the terminal it was started from going away halfway: once a
`host setup | head` died of a closed pipe between `fallocate` and `mkswap`, leaving the machine
with its swap off. Output that can no longer be written is now dropped instead of ending the run;
each command's own output is collected and printed by this process, so a closed pipe never reaches
the command; the terminal's hang-up is ignored while the commands run; and a `/swap.img` an
interruption left out of use is finished on the next run.
"""

import contextlib
import getpass
import os
import shutil
import signal
import subprocess
import sys
from collections.abc import Mapping
from pathlib import Path
from types import ModuleType
from typing import Any, Final

from dreamference.hardware.gpu_platform import (
    PLATFORM_STRIX_HALO_LINUX,
    current_platform,
    kernel_meets_strix_floor,
    kfd_has_svm,
)
from dreamference.vllm_server.host_root_helper import HELPER_PATH
from dreamference.vllm_server.vllm_server_manager import (
    EARLYOOM_ARGS,
    MIN_SWAP_GB,
    WATERMARK_SCALE_FACTOR,
    VLLMServerManager,
)

grp: ModuleType | None
try:
    import grp
except ImportError:  # Windows, where only the release builder imports this package
    grp = None

SWAP_FILE: Final[str] = "/swap.img"
SYSCTL_FILE: Final[str] = "/etc/sysctl.d/99-dreamference.conf"
SETUP_PROC_SYS: Final = Path("/proc/sys")
SETUP_SYSCTL_DIR: Final = Path("/etc/sysctl.d")
SETUP_STATE_DIR: Final = Path("/var/lib/ragon-host-setup")
SETUP_TRUST_ROOT: Final = Path("/")
EARLYOOM_DEFAULTS: Final[str] = "/etc/default/earlyoom"
FSTAB: Final[str] = "/etc/fstab"
# How long `sudo -n true` may take to say whether sudo would ask for a password.
SUDO_PROBE_SECONDS: Final[int] = 10
# `root_mode` when sudo runs a role node's root helper, and nothing else, without a password.
HELPER_MODE: Final[str] = "helper"
DOCKER_SOCKET: Final[str] = "/var/run/docker.sock"
# Where NVIDIA documents installing the two things DGX OS ships and a plain Ubuntu does not. Every
# GB10 machine ships DGX OS (HP and Lenovo also document Ubuntu 24.04), so these matter only to a
# machine reinstalled with Ubuntu; none has been seen here (specs/DREAMFERENCE_SETUP.md §3.5).
DOCKER_INSTALL_URL: Final[str] = "https://docs.docker.com/engine/install/ubuntu/"
TOOLKIT_INSTALL_URL: Final[str] = (
    "https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html"
)
# Any one on PATH means the NVIDIA Container Toolkit is installed: `nvidia-ctk` since 1.12, the
# hook and the CLI in every version.
TOOLKIT_COMMANDS: Final[tuple] = (
    "nvidia-ctk",
    "nvidia-container-runtime-hook",
    "nvidia-container-cli",
)

# Disk left free after the swap file is made: a root filesystem filled to the last block by its
# own swap file is a worse machine than one with too little swap.
SWAP_DISK_MARGIN_GB: Final[float] = 20.0


# Keys, names and mode strings the setup steps are matched on.
STEP_COMMANDS_KEY: Final[str] = "commands"
BWRAP_STEP_NAME: Final[str] = "let bubblewrap create its sandbox"
BWRAP_ERROR_PREFIX: Final[str] = "bwrap:"
MODE_ROOT: Final[str] = "root"
MODE_SUDO: Final[str] = "sudo"
MODE_SUDO_NONINTERACTIVE: Final[str] = "sudo -n"
SWAP_TYPE_FILE: Final[str] = "file"
SWAP_TYPE_NAME: Final[str] = "swap"
# An /etc/fstab line has six fields; a swap entry needs at least four to be read, and three to
# carry its file and type.
FSTAB_MIN_FIELDS: Final[int] = 4
FSTAB_TYPE_FIELDS: Final[int] = 3
MANUAL_HELPER_INSTALL: Final[str] = "sudo ragon-admin host root-helper install"
MANUAL_HELPER_REMOVE: Final[str] = "sudo ragon-admin host root-helper remove"
MANUAL_HOST_SETUP: Final[str] = "ragon-admin host setup"
CHECK_STATE_OK: Final[str] = "ok"
CHECK_STATE_WARN: Final[str] = "warn"
CHECK_STATE_FAIL: Final[str] = "fail"
SANDBOX_CHECK_ID: Final[str] = "sandbox"
ALLOWED_HELPER_VERBS: Final[frozenset[str]] = frozenset(
    {
        "sysstat",
        "earlyoom",
        "swap",
        "sysctl",
        "docker-group",
        "bubblewrap",
        "bwrap-profile",
    }
)


def _reversible_owner() -> int | None:
    """The privileged Linux adapter requires an administrator invocation."""
    return 0 if hasattr(os, "geteuid") and os.geteuid() == 0 else None


class HostSafetySetup:
    """Finds what `check_host_safety()` would refuse over, and applies the fixes."""

    @classmethod
    def steps(cls, *, airgap_user: str | None = None) -> list[dict[str, Any]]:
        """Lists what has to change before a model may load.

        Args:
            airgap_user: The installing account when preparing a node under sudo.

        Returns:
            List[Dict[str, Any]]: One entry per failing check, in the order they are applied:
            `name`, `why` (one line), `commands` (argv lists to run as root, without `sudo`), and
            `manual` (set instead of `commands` when the fix is not safe to automate, saying what
            to do). Empty when the host already passes.
        """
        found: list[dict[str, Any]] = []
        for step in (
            cls._sysstat_step(),
            cls._oom_step(),
            cls._swap_step(),
            *cls._sysctl_steps(),
            cls._container_step(),
            cls._strix_halo_step(),
            cls._sandbox_step(),
            cls._browser_sandbox_step(),
            cls._wifi_step(),
            cls._network_retry_step(),
        ):
            if step is not None:
                found.append(cls._without_downloads(step, airgap_user=airgap_user))
        return found

    @staticmethod
    def _without_downloads(
        step: dict[str, Any], *, airgap_user: str | None = None
    ) -> dict[str, Any]:
        """The step as it is, or, on an air-gapped node, with its package install left to the owner.

        Args:
            step: One step of `steps()`.
            airgap_user: The installing account when preparing a node under sudo.

        Returns:
            dict[str, Any]: The same step; or, when a command installs a package and the node is
            air-gapped, a manual step that says what is missing and how to bring it.
        """
        from dreamference.config.airgapped_resolver import AirgappedResolver

        installs = [
            command[3:]
            for command in step.get("commands", [])
            if command[:3] == ["apt-get", "install", "-y"]
        ]
        if not installs:
            return step
        packages = " ".join(package for names in installs for package in names)
        refusal = AirgappedResolver.refuse_fetch(
            f"the package {packages}",
            f"install it from your own package mirror or media (`sudo apt-get install -y "
            f"{packages}`), then run `ragon-admin host setup` again.",
            user=airgap_user,
        )
        if refusal is None:
            return step
        return {"name": step["name"], "why": step["why"], "manual": refusal}

    @classmethod
    def root_helper_summary(cls) -> dict[str, object]:
        """Return safe root-helper status metadata for Admin without running root commands.

        Returns:
            dict[str, object]: Installation, safety, passwordless probe state, verbs, and manual
            install/remove commands.
        """
        from dreamference.vllm_server.host_root_helper import HostRootHelper

        try:
            raw = HostRootHelper.status()
        except Exception:  # noqa: BLE001 — unreadable helper status degrades fail-closed
            raw = {}
        verbs_raw = raw.get("verbs")
        verbs = (
            [str(verb) for verb in verbs_raw if isinstance(verb, str)]
            if isinstance(verbs_raw, list)
            else []
        )
        return {
            "installed": raw.get("installed") is True,
            "safe": raw.get("safe") is True,
            "current": raw.get("current") is True,
            "works": raw.get("works") is True,
            "path": str(raw.get("path") or HostRootHelper.helper_path),
            "verbs": verbs,
            "manualInstall": MANUAL_HELPER_INSTALL,
            "manualRemove": MANUAL_HELPER_REMOVE,
        }

    @classmethod
    def checks(cls, helper_status: Mapping[str, object] | None = None) -> dict[str, object]:
        """Evaluate every host check and return structured ok/warn/fail items with plain fixes.

        Args:
            helper_status: Optional pre-read `root_helper_summary()` mapping.

        Returns:
            dict[str, object]: `ok`, `checks`, and `rootHelper` for the selected node.
        """
        helper_info = (
            dict(helper_status) if helper_status is not None else cls.root_helper_summary()
        )
        sysctl_by_name = {step["name"]: step for step in cls._sysctl_steps()}
        min_free = VLLMServerManager.min_free_kbytes()
        min_free_name = f"set vm.min_free_kbytes={min_free}"
        watermark_name = f"set vm.watermark_scale_factor={WATERMARK_SCALE_FACTOR}"

        specs: list[tuple[str, str, str, dict[str, Any] | None, str]] = [
            (
                "sysstat",
                "System activity recorder (sysstat)",
                "fail",
                cls._sysstat_step(),
                "sar is installed to record host load and memory history.",
            ),
            (
                "earlyoom",
                "Out-of-memory guard (earlyoom)",
                "fail",
                cls._oom_step(),
                "earlyoom is armed with host-safety memory thresholds.",
            ),
            (
                "swap",
                "Swap space",
                "fail",
                cls._swap_step(),
                f"Swap space meets the {MIN_SWAP_GB:.0f} GB floor.",
            ),
            (
                "sysctl.min_free_kbytes",
                "Emergency free memory (vm.min_free_kbytes)",
                "fail",
                sysctl_by_name.get(min_free_name),
                f"vm.min_free_kbytes meets the {min_free} kB reserve.",
            ),
            (
                "sysctl.watermark_scale_factor",
                "Background reclaim watermark (vm.watermark_scale_factor)",
                "fail",
                sysctl_by_name.get(watermark_name),
                f"vm.watermark_scale_factor meets {WATERMARK_SCALE_FACTOR}.",
            ),
            (
                "container",
                "Container runtime (Docker)",
                "fail",
                cls._container_step(),
                "Docker and GPU container runtime access are ready.",
            ),
        ]
        if current_platform() == PLATFORM_STRIX_HALO_LINUX:
            specs.append(
                (
                    "strix_halo",
                    "Strix Halo kernel and KFD SVM",
                    "fail",
                    cls._strix_halo_step(),
                    "Kernel floor and KFD shared virtual memory are active.",
                )
            )
        items = [cls._format_check(spec, helper_info) for spec in specs]
        items.append(cls._sandbox_check_item(helper_info))
        items.append(
            cls._format_check(
                (
                    "browser_sandbox",
                    "Clean browser sandbox (AppArmor)",
                    "warn",
                    cls._browser_sandbox_step(),
                    "Clean browser user-namespace sandbox requires no additional AppArmor step.",
                ),
                helper_info,
            )
        )
        items.append(
            cls._format_check(
                (
                    "wifi_power_save",
                    "Wi-Fi multicast power saving",
                    "warn",
                    cls._wifi_step(),
                    "Wi-Fi power saving will not drop LAN mDNS discovery.",
                ),
                helper_info,
            )
        )
        items.append(
            cls._format_check(
                (
                    "network_retry",
                    "Network reconnect retry limit",
                    "warn",
                    cls._network_retry_step(),
                    "Network profiles keep retrying after router outages.",
                ),
                helper_info,
            )
        )
        ok = not any(item["state"] == CHECK_STATE_FAIL for item in items)
        return {"ok": ok, "checks": items, "rootHelper": helper_info}

    @classmethod
    def _sandbox_check_item(cls, helper_info: Mapping[str, object]) -> dict[str, object]:
        step = cls._sandbox_step()
        if step is not None:
            return cls._format_check(
                ("sandbox", "Command sandbox (bubblewrap)", "fail", step, ""),
                helper_info,
            )
        if cls.sandbox_works() is None:
            return {
                "id": "sandbox",
                "title": "Command sandbox (bubblewrap)",
                "name": "Command sandbox (bubblewrap)",
                "state": "warn",
                "explanation": (
                    "bubblewrap is installed, and user-systemd sandbox probing is unavailable in "
                    "this session."
                ),
                "fix": None,
            }
        return {
            "id": "sandbox",
            "title": "Command sandbox (bubblewrap)",
            "name": "Command sandbox (bubblewrap)",
            "state": "ok",
            "explanation": "bubblewrap creates unprivileged sandboxes from a clean login.",
            "fix": None,
        }

    @classmethod
    def _format_check(
        cls,
        spec: tuple[str, str, str, dict[str, Any] | None, str],
        helper_info: Mapping[str, object],
    ) -> dict[str, object]:
        check_id, title, problem_state, step, ok_text = spec
        if step is None:
            return {
                "id": check_id,
                "title": title,
                "name": title,
                "state": "ok",
                "explanation": ok_text,
                "fix": None,
            }
        step = cls._without_downloads(step)
        why = str(step.get("why") or "").strip()
        explanation = (why[0].upper() + why[1:] if why else title).rstrip(".") + "."
        return {
            "id": check_id,
            "title": title,
            "name": str(step.get("name") or title),
            "state": problem_state,
            "explanation": explanation,
            "fix": cls._fix_for_step(step, helper_info),
        }

    @classmethod
    def _fix_for_step(
        cls,
        step: Mapping[str, Any],
        helper_info: Mapping[str, object],
    ) -> dict[str, object]:
        manual = step.get("manual")
        if isinstance(manual, str) and manual.strip():
            return {"kind": "manual", "action": None, "verbs": [], "manual": manual, "commands": []}
        commands = [
            cls.command_line(cmd) for cmd in step.get("commands", []) if isinstance(cmd, list)
        ]
        helper_calls = [
            [str(part) for part in verb]
            for verb in step.get("helper", [])
            if isinstance(verb, list) and verb
        ]
        verbs = [" ".join(verb) for verb in helper_calls]
        if helper_calls and cls._helper_supports(helper_calls, helper_info):
            return {
                "kind": "action",
                "action": "host.setup",
                "verbs": verbs,
                "manual": MANUAL_HOST_SETUP,
                "commands": commands,
            }
        if helper_calls:
            return {
                "kind": "manual",
                "action": "host.root-helper.install",
                "verbs": verbs,
                "manual": MANUAL_HELPER_INSTALL,
                "commands": commands,
            }
        return {
            "kind": "manual",
            "action": None,
            "verbs": [],
            "manual": MANUAL_HOST_SETUP,
            "commands": commands,
        }

    @staticmethod
    def _helper_supports(
        helper_calls: list[list[str]],
        helper_info: Mapping[str, object],
    ) -> bool:
        if helper_info.get("safe") is not True or helper_info.get("works") is not True:
            return False
        raw_verbs = helper_info.get("verbs")
        installed_verbs = (
            {verb.split(" ", 1)[0] for verb in raw_verbs if isinstance(verb, str)}
            if isinstance(raw_verbs, list)
            else set()
        )
        return all(
            call[0] in ALLOWED_HELPER_VERBS and call[0] in installed_verbs for call in helper_calls
        )

    @classmethod
    def setup_admin(cls) -> dict[str, object]:
        """Apply automated fixes exclusively through the verified node root helper (`host.setup`).

        Never invokes interactive sudo or raw shell commands even if passwordless sudo exists;
        steps without a supported root-helper verb return `skipped` or `manual`.

        Returns:
            dict[str, object]: `ok`, per-step `steps` outcomes, refreshed `checks`, and `rootHelper`.
        """
        from dreamference.vllm_server.host_root_helper import HostRootHelper

        before_steps = cls.steps()
        helper_info = cls.root_helper_summary()
        outcomes: list[dict[str, object]] = []
        hangup = cls._ignore_hangup()
        try:
            for step in before_steps:
                outcomes.append(
                    cls._apply_admin_step(step, helper_info, HostRootHelper.helper_path)
                )
        finally:
            cls._restore_hangup(hangup)
        after = cls.checks()
        cls._clear_sandbox_turnoff_if_fixed(after)
        return {
            "ok": after["ok"],
            "steps": outcomes,
            "checks": after["checks"],
            "rootHelper": after["rootHelper"],
        }

    @classmethod
    def _apply_admin_step(
        cls,
        step: Mapping[str, Any],
        helper_info: Mapping[str, object],
        helper_path: str,
    ) -> dict[str, object]:
        name = str(step.get("name") or "host check")
        manual = step.get("manual")
        if isinstance(manual, str) and manual.strip():
            return {"name": name, "outcome": "manual", "manual": manual}
        helper_calls = [
            [str(part) for part in verb]
            for verb in step.get("helper", [])
            if isinstance(verb, list) and verb
        ]
        if not helper_calls:
            return {"name": name, "outcome": "manual", "manual": MANUAL_HOST_SETUP}
        if not cls._helper_supports(helper_calls, helper_info):
            return {"name": name, "outcome": "skipped", "manual": MANUAL_HELPER_INSTALL}
        for verb in helper_calls:
            if not cls._run_as_root([helper_path, *verb], MODE_SUDO_NONINTERACTIVE):
                return {"name": name, "outcome": "skipped", "manual": MANUAL_HOST_SETUP}
        return {"name": name, "outcome": "done", "manual": None}

    @staticmethod
    def _clear_sandbox_turnoff_if_fixed(after: Mapping[str, object]) -> None:
        raw_checks = after.get("checks")
        if not isinstance(raw_checks, list):
            return
        sandbox_ok = any(
            isinstance(item, Mapping)
            and item.get("id") == SANDBOX_CHECK_ID
            and item.get("state") == CHECK_STATE_OK
            for item in raw_checks
        )
        if not sandbox_ok:
            return
        from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite

        if SandboxPrerequisite.turned_off():
            SandboxPrerequisite._forget()

    @classmethod
    def check(cls) -> bool:
        """Prints what `setup` would do, changing nothing.

        Returns:
            bool: True if the host already passes every check.
        """
        steps = cls.steps()
        if not steps:
            cls._say(
                "✅ Host setup: nothing to do. This machine has what a model load and ragon's sandbox need."
            )
            return True
        cls._say(f"⚠️  Host setup: {len(steps)} thing(s) to fix on this machine.\n")
        for number, step in enumerate(steps, 1):
            cls._describe(number, step)
        if any(STEP_COMMANDS_KEY in step for step in steps):
            cls._say(
                "💡 `ragon-admin host setup` runs the commands listed (sudo asks for your password)."
            )
        return False

    @classmethod
    def setup_reversible(cls, *, yes: bool, dry_run: bool, restore: bool) -> bool:
        """Preview, apply or restore the supported reversible Linux host settings.

        Args:
            yes: Explicit approval to apply the fresh preview without reading a terminal.
            dry_run: Display the plan without changing the host or journal.
            restore: Preview or apply the recorded inverse instead of setup.

        Returns:
            bool: Whether the requested operation completed.
        """
        from dreamference.vllm_server.host_setup_store import HostSetupStore
        from dreamference.vllm_server.host_setup_sysctl import HostSetupSysctl, read_boot_id
        from dreamference.vllm_server.host_setup_transaction import (
            HostSetupTransaction,
            SetupTarget,
        )

        if not sys.platform.startswith("linux"):
            cls._say("Reversible host setup currently supports Linux sysctls.")
            return False
        owner = _reversible_owner()
        if owner is None:
            cls._say("Run reversible host setup as an administrator to read the protected state.")
            return False
        store = HostSetupStore(SETUP_STATE_DIR, owner, SETUP_TRUST_ROOT)
        targets: dict[str, SetupTarget] = {}
        for name, floor, _ in cls._sysctl_requirements():
            targets.update(
                HostSetupSysctl(name, floor, SETUP_PROC_SYS, SETUP_SYSCTL_DIR, store).targets()
            )
        if not restore:
            cls._say(
                "This preview covers Linux sysctls. Other host setup checks are outside this mode."
            )

        def confirm() -> bool:
            if yes:
                return True
            if not sys.stdin.isatty():
                return False
            try:
                return input("Approve this host setup plan? [y/N] ").strip().lower() in {"y", "yes"}
            except EOFError:
                return False

        boot_id = None if restore else read_boot_id(SETUP_PROC_SYS)
        return HostSetupTransaction(store, targets, cls._say, boot_id=boot_id).run(
            dry_run=dry_run, restore=restore, confirm=confirm
        )

    @classmethod
    def setup(cls, yes: bool = False) -> bool:
        """Applies every fix that is safe to automate, then reads the host again.

        Args:
            yes: Never wait for input (`ragon-admin host setup --yes`, as `install.sh` runs it):
                run the commands with `sudo -n`, and change nothing if sudo would ask for a password.

        Returns:
            bool: True if the host passes every check afterwards.
        """
        steps = cls.steps()
        if not steps:
            cls._say(
                "✅ Host setup: nothing to do. This machine has what a model load and ragon's sandbox need."
            )
            return True
        mode = cls.root_mode(yes, helper=True)
        if mode is None:
            reason = (
                "sudo needs a password and --yes never waits for one"
                if yes
                else "sudo cannot ask for a password here (no terminal)"
            )
            cls._say(
                f"⚠️  {reason}, so nothing was changed.\n"
                "   Run `ragon-admin host setup` in a terminal, or run these yourself:\n"
            )
        hangup = cls._ignore_hangup()
        try:
            for number, step in enumerate(steps, 1):
                cls._describe(number, step)
                if mode is None or step.get("manual"):
                    continue
                commands, run_mode = cls._step_commands(step, mode)
                for command in commands:
                    if not cls._run_as_root(command, run_mode):
                        cls._say(
                            f'❌ That command failed; the rest of "{step["name"]}" was skipped.'
                        )
                        break
        finally:
            cls._restore_hangup(hangup)
        remaining = cls.steps()
        if not any(step["name"] == BWRAP_STEP_NAME for step in remaining):
            # A "turn it off" answer given to `SandboxPrerequisite` no longer applies.
            from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite

            if SandboxPrerequisite.turned_off():
                SandboxPrerequisite._forget()
                cls._say(
                    "💡 Night Shift was turned off for the sandbox; `ragon-admin night enable` puts the timer back."
                )
        if not remaining:
            cls._say(
                "✅ Host setup: this machine now has what a model load and ragon's sandbox need."
            )
            return True
        cls._say(
            f"⚠️  {len(remaining)} thing(s) still to fix: "
            + "; ".join(step["name"] for step in remaining)
            + "."
        )
        return False

    @classmethod
    def _step_commands(cls, step: dict[str, Any], mode: str) -> tuple[list[list[str]], str]:
        """Return the commands that apply one step's fix, and the root mode to run them in.

        Args:
            step: One of `steps()`.
            mode: What `root_mode` decided.

        Returns:
            tuple[list[list[str]], str]: The step's commands as they are, or, when sudo allows only
            a role node's root helper, the helper's verbs for it run with `sudo -n` (none, said so,
            when the helper does not do this fix).
        """
        if mode != HELPER_MODE:
            return step["commands"], mode
        # A role node's sudoers allows its root helper and nothing else.
        commands = [[HELPER_PATH, *argv] for argv in step.get("helper", [])]
        if not commands:
            cls._say(
                "⚠️  The node's root helper does not do this one; run `ragon-admin host setup` in a terminal."
            )
        return commands, "sudo -n"

    @classmethod
    def root_mode(cls, yes: bool = False, helper: bool = False) -> str | None:
        """Decides how a command is run as root, running nothing that changes the machine.

        Args:
            yes: Never wait for input, so a password prompt is not an option.
            helper: The caller can run its commands as the role node's root helper's verbs
                (only `setup` can).

        Returns:
            Optional[str]: `root` (this process is root, so no sudo), `sudo` (sudo may ask on this
            terminal), `sudo -n` (sudo needs no password: a NOPASSWD rule or a fresh timestamp),
            `helper` (sudo runs only `HELPER_PATH` without one), or None when root cannot be had
            without asking someone who is not there.
        """
        if hasattr(os, "geteuid") and os.geteuid() == 0:
            return "root"
        if shutil.which("sudo") is None:
            return None
        if not yes and sys.stdin.isatty():
            return "sudo"
        if cls.passwordless_sudo():
            return "sudo -n"
        return HELPER_MODE if helper and cls.helper_works() else None

    @classmethod
    def passwordless_sudo(cls) -> bool:
        """Whether sudo runs a command without asking.

        Returns:
            bool: True if `sudo -n true` succeeds, i.e. sudo would run a command without asking.
        """
        try:
            return (
                subprocess.run(
                    ["sudo", "-n", "true"],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=SUDO_PROBE_SECONDS,
                    check=False,
                ).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def helper_works(cls) -> bool:
        """Return True if the role node's root helper is installed and sudo runs it without asking.

        Returns:
            bool: Whether `sudo -n HELPER_PATH probe` succeeds.
        """
        if not Path(HELPER_PATH).is_file():
            return False
        try:
            return (
                subprocess.run(
                    ["sudo", "-n", HELPER_PATH, "probe"],
                    stdin=subprocess.DEVNULL,
                    capture_output=True,
                    timeout=SUDO_PROBE_SECONDS,
                    check=False,
                ).returncode
                == 0
            )
        except (OSError, subprocess.SubprocessError):
            return False

    @classmethod
    def root_argv(cls, command: list[str], mode: str) -> list[str]:
        """The command line that runs a command as root.

        Args:
            command: The argv, without `sudo`.
            mode: What `root_mode` decided.

        Returns:
            List[str]: The argv to run.
        """
        if mode == MODE_ROOT:
            return list(command)
        if mode == MODE_SUDO_NONINTERACTIVE:
            return ["sudo", "-n", *command]
        return ["sudo", *command]

    # -- the checks, each with its fix -----------------------------------------------------------

    @classmethod
    def _sysstat_step(cls) -> dict[str, Any] | None:
        if shutil.which("sar") is not None:
            return None
        return {
            "name": "install sysstat",
            "why": "its sar/sadc history is the only record of a freeze that survives a hard reset",
            "commands": [
                ["apt-get", "install", "-y", "sysstat"],
                ["sed", "-i", 's/^ENABLED=.*/ENABLED="true"/', "/etc/default/sysstat"],
                ["systemctl", "enable", "--now", "sysstat"],
            ],
            "helper": [["sysstat"]],
        }

    @classmethod
    def _oom_step(cls) -> dict[str, Any] | None:
        if VLLMServerManager._oom_handler_problem() is None:
            return None
        # The line is written whole rather than edited: the stock file's arguments are the fault.
        write_args = [
            "sh",
            "-c",
            f"printf '%s\\n' 'EARLYOOM_ARGS=\"{EARLYOOM_ARGS}\"' > {EARLYOOM_DEFAULTS}",
        ]
        if VLLMServerManager._process_argv("earlyoom") is not None:
            return {
                "name": "arm earlyoom",
                "why": "it is running with thresholds that can never fire, or that kill "
                "healthy loads, on this hardware",
                "commands": [write_args, ["systemctl", "restart", "earlyoom"]],
                "helper": [["earlyoom"]],
            }
        # Installed but stopped, it only has to be started: nothing is downloaded.
        installed = shutil.which("earlyoom") is not None
        return {
            "name": "arm earlyoom" if installed else "install and arm earlyoom",
            "why": "without a memory-pressure handler a model load can freeze the whole machine",
            "commands": [
                *([] if installed else [["apt-get", "install", "-y", "earlyoom"]]),
                write_args,
                ["systemctl", "enable", "earlyoom"],
                ["systemctl", "restart", "earlyoom"],
            ],
            "helper": [["earlyoom"]],
        }

    @classmethod
    def _swap_step(cls) -> dict[str, Any] | None:
        swap_gb = VLLMServerManager._swap_total_gb()
        if swap_gb >= MIN_SWAP_GB * 0.99:
            return None
        step: dict[str, Any] = {
            "name": f"raise swap to {MIN_SWAP_GB:.0f} GB",
            "why": f"swap is {swap_gb:.1f} GB; with too little, the kernel stalls instead of shedding cold pages",
        }
        # zram is not counted (see `_swap_total_gb`), and it is no reason not to resize the swap
        # file beside it: it stays as it is.
        areas = [
            area for area in cls.swap_areas() if not Path(area["name"]).name.startswith("zram")
        ]
        target = f"{MIN_SWAP_GB:.0f}G"
        make = [
            ["fallocate", "-l", target, SWAP_FILE],
            ["chmod", "600", SWAP_FILE],
            ["mkswap", SWAP_FILE],
            ["swapon", SWAP_FILE],
            # Ubuntu's installer lists /swap.img in fstab; a machine without the line would lose
            # the swap, and with it this check, at its next boot.
            [
                "sh",
                "-c",
                f"grep -q '^{SWAP_FILE}[[:space:]]' {FSTAB} || "
                f"{{ if [ -n \"$(tail -c 1 {FSTAB})\" ]; then printf '\\n'; fi; "
                f"printf '%s\\n' '{SWAP_FILE} none swap sw 0 0'; }} >> {FSTAB}",
            ],
        ]
        only_the_swap_file = (
            len(areas) == 1 and areas[0]["name"] == SWAP_FILE and areas[0]["type"] == SWAP_TYPE_FILE
        )
        if areas and not only_the_swap_file:
            listed = ", ".join(f"{area['name']} ({area['type']})" for area in areas)
            step["manual"] = (
                f"This machine's swap is {listed}, not the single {SWAP_FILE} Ubuntu sets up, so "
                f"it is not resized automatically. Bring the total to {MIN_SWAP_GB:.0f} GB "
                f"yourself, for example by adding a swap file beside what is there."
            )
            return step
        existing_gb = areas[0]["size_gb"] if areas else 0.0
        if not areas and Path(SWAP_FILE).exists():
            if not cls.is_swap_file(SWAP_FILE):
                step["manual"] = (
                    f"{SWAP_FILE} exists but is not in use as swap. Check what it is, then "
                    f"`sudo swapon {SWAP_FILE}` or remove it and run this again."
                )
                return step
            # This machine's swap file, switched off: what a resize interrupted after its swapoff
            # leaves (measured: swapoff and fallocate done, mkswap not, so the file was
            # 64 GB under its old 16 GB header and the machine had no swap at all). The same
            # commands finish it: fallocate leaves a file of that size as it is, and mkswap
            # rewrites the header. What the file held is not data: it was swap that is off.
            step["why"] = (
                f"{SWAP_FILE} is this machine's swap file but is not in use (an interrupted "
                f"resize leaves it so), and swap is {swap_gb:.1f} GB"
            )
            existing_gb = cls._file_gb(SWAP_FILE)
        free_gb = cls._disk_free_gb("/")
        if free_gb + existing_gb < MIN_SWAP_GB + SWAP_DISK_MARGIN_GB:
            step["manual"] = (
                f"The root filesystem has {free_gb:.0f} GB free; a {MIN_SWAP_GB:.0f} GB swap "
                f"file needs that and {SWAP_DISK_MARGIN_GB:.0f} GB to spare. Free some space first."
            )
            return step
        if areas:
            # `swapoff` moves everything swapped out back into memory, so it must fit.
            used_gb = areas[0]["used_gb"]
            if used_gb > cls._mem_available_gb() - 4.0:
                step["manual"] = (
                    f"{used_gb:.1f} GB is swapped out now and would not fit back into memory, "
                    f"so {SWAP_FILE} cannot be resized while this much is running. Stop the "
                    f"model server (`ragon-admin server stop`) and run this again."
                )
                return step
            make.insert(0, ["swapoff", SWAP_FILE])
        step["commands"] = make
        step["helper"] = [["swap"]]
        return step

    @classmethod
    def _sysctl_requirements(cls) -> tuple[tuple[str, int, str], ...]:
        return (
            (
                "vm.min_free_kbytes",
                VLLMServerManager.min_free_kbytes(),
                "a larger emergency pool keeps allocations from stalling on reclaim",
            ),
            (
                "vm.watermark_scale_factor",
                WATERMARK_SCALE_FACTOR,
                "background reclaim starts earlier and stays ahead of the loader",
            ),
        )

    @classmethod
    def _sysctl_steps(cls) -> list[dict[str, Any]]:
        steps = []
        for name, wanted, why in cls._sysctl_requirements():
            current = VLLMServerManager._sysctl_int(name)
            if current is None or current >= wanted:
                continue
            line = f"{name}={wanted}"
            steps.append(
                {
                    "name": f"set {line}",
                    "why": f"it is {current}; {why}",
                    "commands": [
                        ["sysctl", "-w", line],
                        # Kept across reboots, and written once however often this runs.
                        [
                            "sh",
                            "-c",
                            f"grep -qx '{line}' {SYSCTL_FILE} 2>/dev/null || echo '{line}' >> {SYSCTL_FILE}",
                        ],
                    ],
                    "helper": [["sysctl", name]],
                }
            )
        return steps

    @classmethod
    def _container_step(cls) -> dict[str, Any] | None:
        """The model server runs in Docker with `--gpus all`, which needs Docker.

        The NVIDIA Container Toolkit, and a user who may talk to the daemon.

        DGX OS ships all three, which is why `check_host_safety()` never had to ask; a GB10 machine
        reinstalled with plain Ubuntu (HP and Lenovo document it) has none of them, and the first
        sign used to be a `docker run` error from `server start`. Installing Docker and the toolkit
        means adding a vendor's apt repository, so those two are explained, not done. Joining the
        `docker` group is one command, and it is done.
        """
        strix = current_platform() == PLATFORM_STRIX_HALO_LINUX
        if strix and shutil.which("docker") is None:
            return {
                "name": "install Docker",
                "why": "the model server runs in a Docker container; the AMD GPU is passed through "
                "as devices, so no vendor container toolkit is needed",
                "manual": f"Install Docker Engine ({DOCKER_INSTALL_URL}), then run this again.",
            }
        if shutil.which("docker") is None:
            return {
                "name": "install Docker and the NVIDIA Container Toolkit",
                "why": "the model server runs in a Docker container; DGX OS ships both, plain Ubuntu neither",
                "manual": (
                    f"Install Docker Engine ({DOCKER_INSTALL_URL}) and the NVIDIA Container "
                    f"Toolkit ({TOOLKIT_INSTALL_URL}), then run this again."
                ),
            }
        if not strix and not any(shutil.which(command) for command in TOOLKIT_COMMANDS):
            return {
                "name": "install the NVIDIA Container Toolkit",
                "why": "without it `docker run --gpus all` fails, so no model server can start",
                "manual": (
                    f"Install it from NVIDIA's apt repository ({TOOLKIT_INSTALL_URL}), then "
                    f"`sudo nvidia-ctk runtime configure --runtime=docker` and "
                    f"`sudo systemctl restart docker` (which restarts every running container)."
                ),
            }
        if cls._may_use_docker():
            return None
        user = cls._user()
        return {
            "name": f"let {user} use Docker",
            "why": f"{user} is not in the docker group, so every docker command Ragon runs is refused; "
            f"it takes effect at your next login",
            "commands": [["usermod", "-aG", "docker", user]],
            "helper": [["docker-group"]],
        }

    @classmethod
    def _strix_halo_step(cls) -> dict[str, Any] | None:
        """Strix Halo only: the kernel floor and KFD's SVM, explained and never changed.

        Raising the kernel or the boot line is a reboot's worth of change, so this only says what
        to do; it never writes GRUB and never reboots.
        """
        if current_platform() != PLATFORM_STRIX_HALO_LINUX:
            return None
        release = os.uname().release
        if not kernel_meets_strix_floor(release):
            return {
                "name": f"update the kernel ({release})",
                "why": "AMD's two KFD fixes for gfx1151 are in 6.18.4, Ubuntu 24.04's HWE kernel "
                "6.17.0-19 and its OEM kernel 6.14.0-1018 or later",
                "manual": "Install a newer kernel with apt and reboot when it suits you.",
            }
        if kfd_has_svm() is False:
            return {
                "name": "use a kernel with KFD SVM",
                "why": "KFD does not report the SVM capability (0x08000000): CONFIG_HSA_AMD_SVM is off",
                "manual": "Install the distribution's generic or HWE kernel, then reboot.",
            }
        return None

    @classmethod
    def _sandbox_step(cls) -> dict[str, Any] | None:
        """The one prerequisite here that is `ragon`'s, not the model server's: its command sandbox.

        Ubuntu 24.04 sets `kernel.apparmor_restrict_unprivileged_userns=1`, under which bubblewrap
        (and so Codex's sandbox, Night Shift's tasks and the code indexers) fails unless an
        AppArmor profile allows it. On the machine this was written on it had only ever worked
        because every shell was a child of a snap-confined IDE; from a plain terminal, an SSH
        login or a systemd timer every sandboxed command failed (measured).
        """
        from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite

        if shutil.which("bwrap") is None:
            # GNOME pulls bubblewrap in (WebKit and the desktop portal depend on it), so DGX OS has
            # it; a machine installed as Ubuntu Server does not. Codex falls back to a bundled copy
            # Ragon does not install, and Night Shift, node jobs and the code indexers call the
            # system one, so it is installed, with the profile at the same time where it is needed.
            profile = SandboxPrerequisite.fix_commands() or []
            return {
                "name": "install bubblewrap",
                "why": "`ragon`'s command sandbox, Night Shift tasks, node jobs and the code indexers all run in it",
                "commands": [["apt-get", "install", "-y", "bubblewrap"], *profile],
                "helper": [["bubblewrap"], *cls._profile_helper(profile)],
            }
        if cls.sandbox_works() is not False:
            return None
        step: dict[str, Any] = {
            "name": "let bubblewrap create its sandbox",
            "why": "from an ordinary login `bwrap` is refused a user namespace, so every command "
            "`ragon` runs in its sandbox fails, as do Night Shift tasks and the code indexers",
        }
        commands = SandboxPrerequisite.fix_commands()
        if commands is None:
            step["manual"] = (
                "bubblewrap is refused a user namespace, but not by Ubuntu's AppArmor "
                "restriction (kernel.apparmor_restrict_unprivileged_userns is not 1 here), "
                "so an AppArmor profile would not help. Check user.max_user_namespaces and, "
                "on Debian kernels, kernel.unprivileged_userns_clone."
            )
            return step
        # An AppArmor profile for bubblewrap alone, the shape of Ubuntu's own for sandboxing
        # programs; see sandbox_prerequisite.py for why not the sysctl.
        step["commands"] = commands
        step["helper"] = cls._profile_helper(commands)
        return step

    @classmethod
    def _profile_helper(cls, commands: list[list[str]]) -> list[list[str]]:
        """Return the root helper's verb for the profile fix, if it is the helper's to do.

        The helper installs our profile and loads it; with another profile attaching to
        bubblewrap (`fix_commands`' other answer) it has nothing to do, and a terminal does it.
        """
        from dreamference.vllm_server.sandbox_prerequisite import PROFILE_PATH

        return (
            [["bwrap-profile"]]
            if commands and commands[-1] == ["apparmor_parser", "-r", PROFILE_PATH]
            else []
        )

    @classmethod
    def _browser_sandbox_step(cls) -> dict[str, object] | None:
        """AppArmor `userns` profile for the user-local clean browser when installed on Linux."""
        from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

        return CleanBrowserInstaller.linux_apparmor_step()

    @classmethod
    def _wifi_step(cls) -> dict[str, Any] | None:
        """Wi-Fi power saving, which NetworkManager turns on by default.

        It loses most of the multicast a client's mDNS browse for this node depends on (measured
        On the MT7925 both GB10 machines here use). Ethernet only, or no
        NetworkManager: nothing.
        """
        from dreamference.vllm_server.wifi_power_save import WifiPowerSave

        return WifiPowerSave.step()

    @classmethod
    def _network_retry_step(cls) -> dict[str, Any] | None:
        """NetworkManager's retry limit: after four failed tries it blocks the connection.

        A router outage then leaves the node off the LAN until a reboot. Without NetworkManager
        (systemd-networkd with wpa_supplicant retries forever by itself): nothing.
        """
        from dreamference.vllm_server.network_retry_forever import NetworkRetryForever

        return NetworkRetryForever.step()

    # -- readings --------------------------------------------------------------------------------

    @classmethod
    def sandbox_works(cls) -> bool | None:
        """Tries bubblewrap from a process with no inherited AppArmor label.

        A transient unit of the user's systemd, which is how a login shell, an SSH session and the
        Night Shift timer run.

        Trying it from this process would only test whatever happens to confine the caller.

        Returns:
            Optional[bool]: True or False, or None where it cannot be tried (no bubblewrap, no
            user systemd), in which case nothing is reported.
        """
        if shutil.which("bwrap") is None or shutil.which("systemd-run") is None:
            return None
        try:
            result = subprocess.run(
                [
                    "systemd-run",
                    "--user",
                    "--wait",
                    "--pipe",
                    "--quiet",
                    "--collect",
                    "--",
                    "bwrap",
                    "--ro-bind",
                    "/",
                    "/",
                    "--unshare-net",
                    "true",
                ],
                capture_output=True,
                text=True,
                timeout=30,
                stdin=subprocess.DEVNULL,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        output = result.stdout + result.stderr
        if BWRAP_ERROR_PREFIX in output:
            return False
        return True if result.returncode == 0 else None

    @classmethod
    def _may_use_docker(cls) -> bool:
        """Whether this user may run docker.

        Returns:
            bool: True if this user can reach the Docker daemon: the socket is writable to this
            process (root, an ACL, a rootless daemon elsewhere), or the user is listed in the
            `docker` group, which counts before the next login makes it true for processes too.
        """
        if not Path(DOCKER_SOCKET).exists() or os.access(DOCKER_SOCKET, os.W_OK):
            return True
        if grp is None:
            return True
        try:
            return cls._user() in grp.getgrnam("docker").gr_mem
        except KeyError:
            return True  # no docker group to join: the socket is someone else's design
        except OSError:
            return True

    @classmethod
    def _user(cls) -> str:
        return os.environ.get("SUDO_USER") or getpass.getuser()

    @classmethod
    def swap_areas(cls) -> list[dict[str, Any]]:
        """Reads the swap areas in use from `/proc/swaps`.

        Returns:
            List[Dict[str, Any]]: `name`, `type` (`file` or `partition`), `size_gb` and `used_gb`
            for each; empty when there is no swap or the file cannot be read.
        """
        areas: list[dict[str, Any]] = []
        try:
            with Path("/proc/swaps").open() as handle:
                lines = handle.read().splitlines()[1:]
        except OSError:
            return areas
        for line in lines:
            fields = line.split()
            if len(fields) < FSTAB_MIN_FIELDS:
                continue
            try:
                areas.append(
                    {
                        "name": fields[0],
                        "type": fields[1],
                        "size_gb": int(fields[2]) / (1024**2),
                        "used_gb": int(fields[3]) / (1024**2),
                    }
                )
            except ValueError:
                continue
        return areas

    @classmethod
    def is_swap_file(cls, path: str) -> bool:
        """Whether a file that is not in use is nonetheless this machine's swap file.

        `/etc/fstab` mounts it as swap, or its header says so (readable by root only).

        Args:
            path: The file.

        Returns:
            bool: True if it is safe to `mkswap` it.
        """
        try:
            with Path(FSTAB).open() as handle:
                for line in handle:
                    fields = line.split("#", 1)[0].split()
                    if (
                        len(fields) >= FSTAB_TYPE_FIELDS
                        and fields[0] == path
                        and fields[2] == SWAP_TYPE_NAME
                    ):
                        return True
        except OSError:
            pass
        if shutil.which("blkid") is None:
            return False
        try:
            result = subprocess.run(
                ["blkid", "-p", "-o", "value", "-s", "TYPE", path],
                capture_output=True,
                text=True,
                timeout=10,
                stdin=subprocess.DEVNULL,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.stdout.strip() == SWAP_TYPE_NAME

    @classmethod
    def _file_gb(cls, path: str) -> float:
        try:
            return Path(path).stat().st_size / (1024**3)
        except OSError:
            return 0.0

    @classmethod
    def _disk_free_gb(cls, path: str) -> float:
        try:
            return shutil.disk_usage(path).free / (1024**3)
        except OSError:
            return 0.0

    @classmethod
    def _mem_available_gb(cls) -> float:
        try:
            with Path("/proc/meminfo").open() as handle:
                for line in handle:
                    if line.startswith("MemAvailable:"):
                        return int(line.split()[1]) / (1024**2)
        except (OSError, ValueError, IndexError):
            pass
        return 0.0

    # -- output and the one place sudo runs -------------------------------------------------------

    @classmethod
    def _say(cls, text: str = "") -> None:
        """Prints a line, and carries on when it cannot.

        A reader that went away (`| head`, a dropped SSH session) must not stop a setup between two
        of its commands.

        Args:
            text: The line.
        """
        try:
            sys.stdout.write(f"{text}\n")
            sys.stdout.flush()
        except OSError:  # BrokenPipeError among them
            with contextlib.suppress(OSError):
                sys.stdout = Path(os.devnull).open("w")  # noqa: SIM115  # stays open: it is stdout now

    @classmethod
    def _ignore_hangup(cls) -> Any:
        try:
            return signal.signal(signal.SIGHUP, signal.SIG_IGN)
        except (AttributeError, ValueError, OSError):  # no SIGHUP (Windows), or not the main thread
            return None

    @classmethod
    def _restore_hangup(cls, previous: Any) -> None:
        if previous is None:
            return
        with contextlib.suppress(AttributeError, ValueError, OSError):
            signal.signal(signal.SIGHUP, previous)

    @classmethod
    def _describe(cls, number: int, step: dict[str, Any]) -> None:
        cls._say(f"{number}. {step['name']}: {step['why']}.")
        if step.get("manual"):
            cls._say(f"   {step['manual']}\n")
            return
        for command in step["commands"]:
            cls._say(f"     {cls.command_line(command)}")
        cls._say()

    @classmethod
    def command_line(cls, command: list[str]) -> str:
        """Renders a command as the line a user would type.

        Args:
            command: The argv, without `sudo`.

        Returns:
            str: `sudo …`, with arguments quoted where a shell needs it.
        """
        import shlex

        return "sudo " + " ".join(shlex.quote(part) for part in command)

    @classmethod
    def _run_as_root(cls, command: list[str], mode: str = "sudo") -> bool:
        """Runs one command as root.

        Its output is collected and printed here, so a reader that went away cannot kill it with
        SIGPIPE halfway. As root it also runs in a session of its own, out of reach of the
        terminal's hang-up; through sudo it cannot, because Ubuntu's sudo keeps its timestamp per
        terminal, and a `sudo -n` with no terminal would be refused the password `install.sh` asked
        for once (that script ignores the hang-up itself instead).

        Args:
            command: The argv, without `sudo`.
            mode: What `root_mode` decided; `sudo`, which may ask on the terminal, by default.

        Returns:
            bool: True if it ran and succeeded.
        """
        cls._say(f"🔑 {cls.command_line(command)}")
        try:
            result = subprocess.run(
                cls.root_argv(command, mode),
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                stdin=None if mode == MODE_SUDO else subprocess.DEVNULL,
                start_new_session=mode == MODE_ROOT,
            )
        except OSError as error:
            cls._say(f"❌ {error}")
            return False
        output = (result.stdout or "").rstrip() if isinstance(result.stdout, str) else ""
        if output:
            cls._say(output)
        return result.returncode == 0
